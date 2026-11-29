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
    FileAnalysis, Language, Resolution, analyze_file, create_report, dependency_graph,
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
    Ok(resolve_dependencies(&scanned.analyses, &scanned.paths))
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
