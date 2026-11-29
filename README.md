# codebase-quality-metrics

Coupling and change-history metrics for a codebase, as pure Rust functions. This is a port of the domain logic of `tech-debt-insights` (Python), without its web API, sessions or storage, and with its rendering replaced by plain data.

## Workspace

- `codebase-quality-metrics`: the library. Nothing in it touches the filesystem, the network or a clock: it takes source code as bytes and git history as text, and returns data that implements `serde::Serialize`.
- `codebase-quality-metrics-cli`: the `codebase-quality-metrics` binary. It walks a directory (respecting `.gitignore`, skipping hidden paths) or reads a git log, calls the library and prints JSON.

## What it measures

- **Dependencies**: imports and type usages found with tree-sitter in Java, JavaScript, TypeScript, Python and Rust files (`.java`, `.js`, `.ts`, `.py`, `.rs`). Import targets are the raw text as written (`os`, `'./module'`, `crate::{a, b}`) and are not resolved to files.
- **Report**: items ranked by outgoing and incoming dependency count, the minimum, maximum, average, quartiles and median of those counts, and every circular dependency of two or more items.
- **Graph**: the dependency graph as nodes and edges, each node flagged when it belongs to a strongly connected component, with positions from a seeded force-directed layout.
- **Commits**: from `git log --name-only --pretty=format:"commit %H"`, how often each file changed, a commits × most-changed-files matrix, and the network of files changed together.

## Usage

Enter the dev shell with `direnv allow` (or `nix develop`), then:

```sh
cargo run --release -- dependencies path/to/repository
cargo run --release -- report path/to/repository
cargo run --release -- graph path/to/repository --seed 0
git -C path/to/repository log --name-only --pretty=format:"commit %H" | cargo run --release -- commits - --top 20
```

`commits` leaves out assets, lock files and configuration by default; pass `--keep-all-files` to keep them.

## Differences from tech-debt-insights

- Java imports record the imported name; previously the target was always empty.
- JavaScript and TypeScript find `require` calls nested inside other calls, and ignore `require()` without a string argument. TypeScript `import x = require('y')` is recorded.
- Rust structs and enums no longer list themselves as a type usage; genuine self-references such as `Box<Node>` are kept.
- An empty input gives `null` statistics instead of crashing.
- Git log headers must carry a full commit hash, so a file named `commitlint.config.js` is no longer read as a header, and paths without a dot are no longer at risk of being filtered.
- Graph nodes carry a `tightly_coupled` flag instead of a colour, so the old mismatched legend is gone.
- Output is deterministic: ties are ordered by name, cycles start at their smallest member, and layouts are seeded.
- Statistics fields are named `minimum`, `maximum`, `first_quartile`, `median` and `third_quartile`; the duplicate `percentile2` is gone.
- Dependency fields are `source`, `target` and `kind`, since type-usage edges link type names rather than files.
