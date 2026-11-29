//! Thin I/O shell around the `codebase-quality-metrics` library: walks a
//! directory or reads a git log, calls the pure functions, prints JSON.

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
    Dependency, Language, create_report, dependency_graph, extract_dependencies,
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
    /// List the dependencies found in Java, JavaScript, TypeScript, Python and Rust files.
    Dependencies { directory: PathBuf },
    /// Rank files and types by incoming/outgoing dependencies, with statistics and cycles.
    Report { directory: PathBuf },
    /// Dependency graph nodes and edges, with coupling flags and layout positions.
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
        Command::Dependencies { directory } => print_json(&scan_directory(&directory)?),
        Command::Report { directory } => print_json(&create_report(&scan_directory(&directory)?)),
        Command::Graph { directory, seed } => {
            print_json(&dependency_graph(&scan_directory(&directory)?, seed))
        }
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

/// Extracts dependencies from every supported file under `directory`, skipping
/// hidden and git-ignored paths, with sources relative to `directory`.
fn scan_directory(directory: &Path) -> Result<Vec<Dependency>> {
    if !directory.is_dir() {
        bail!("{} is not a directory", directory.display());
    }
    let mut dependencies = Vec::new();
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
        let Some(language) = Language::from_path(path) else {
            continue;
        };
        let source_code = match fs::read(path) {
            Ok(source_code) => source_code,
            Err(error) => {
                eprintln!("warning: skipping {}: {error}", path.display());
                continue;
            }
        };
        let relative_path = relative_path(directory, path);
        dependencies.extend(extract_dependencies(language, &source_code, &relative_path));
    }
    Ok(dependencies)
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
