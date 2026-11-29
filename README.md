# codebase-quality-metrics

Coupling and change-history metrics for a codebase, as pure Rust functions. This is a port of the domain logic of `tech-debt-insights` (Python), without its web API, sessions or storage, and with its rendering replaced by plain data.

## Workspace

- `codebase-quality-metrics`: the library. Nothing in it touches the filesystem, the network or a clock: it takes source code as bytes and git history as text, and returns data that implements `serde::Serialize`.
- `codebase-quality-metrics-cli`: the `codebase-quality-metrics` binary. It walks a directory (respecting `.gitignore`, skipping hidden paths) or reads a git log, calls the library and prints JSON.

## What it measures

- **Dependencies**: imports and type usages found with tree-sitter in Java, JavaScript, TypeScript, Python and Rust files (`.java`, `.js`, `.ts`, `.py`, `.rs`), resolved to the files that define them. Imports of anything outside the tree are listed separately as external, by package; imports that look local but match no file are listed as unresolved.
- **Report**: files ranked by how many distinct files they depend on and are depended on by, the minimum, maximum, average, quartiles and median of those counts, every circular dependency between two or more files, the external packages ranked by how many files import them, and the unresolved imports.
- **Graph**: the file dependency graph as nodes and edges, each node flagged when it belongs to a strongly connected component, with positions from a seeded force-directed layout.
- **Commits**: from `git log --name-only --pretty=format:"commit %H"`, how often each file changed, a commits × most-changed-files matrix, and the network of files changed together.

## Usage

Enter the dev shell with `direnv allow` (or `nix develop`), then:

```sh
cargo run --release -- analyses path/to/repository
cargo run --release -- dependencies path/to/repository
cargo run --release -- report path/to/repository
cargo run --release -- graph path/to/repository --seed 0
git -C path/to/repository log --name-only --pretty=format:"commit %H" | cargo run --release -- commits - --top 20
```

`commits` leaves out assets, lock files and configuration by default; pass `--keep-all-files` to keep them. `analyses` prints what each file imports and declares before resolution, which helps explain an unexpected external or unresolved import.

## How imports are resolved

Resolution works from file paths and declarations, plus the path aliases of `tsconfig.json`/`jsconfig.json` files; no other build configuration (`Cargo.toml`, `sys.path`, Maven or Gradle source sets) is read.

- **Python**: relative imports start from the importing file's package. Absolute imports match modules under any directory that could be a source root (the tree root, `src/`, …), preferring roots that contain the importing file. `from package import name` resolves to `package/name.py` when `name` is a submodule, else to the package itself.
- **Java**: fully qualified names come from `package` declarations and top-level types, so any source layout works. `import a.b.*` links to every file of package `a.b`. Type usages resolve through single-type imports, then the file's own package, then on-demand imports.
- **JavaScript and TypeScript**: relative specifiers follow Node and TypeScript lookup (`./x` → `x.ts`, `x.tsx`, …, `x/index.ts`; `./x.js` → `x.ts`), and bundler suffixes such as `?raw` are ignored. Bare specifiers go through the path aliases of the nearest `tsconfig*.json` or `jsconfig.json`: `compilerOptions.paths`, and `baseUrl`, following relative `extends` (including SvelteKit's generated `.svelte-kit/tsconfig.json`). A directory with a `svelte.config.*` also gets SvelteKit's `$lib` → `src/lib` when no configuration maps it, so a fresh clone works too. Anything else is a package.
- **Rust**: a crate is a `src/` directory holding `lib.rs` or `main.rs`, named after the directory above it (`core-lib` → `core_lib`). Paths resolve through `crate::`, `self::`, `super::` (inline `mod` blocks taken into account), child modules and the tree's crates. Type usages resolve through `use` declarations, glob imports and qualified paths.

**Re-exports** are followed to the file that defines the imported name: JavaScript/TypeScript barrels (`export { A } from './a'`, `export * from './b'`), Rust `pub use` (including globs), and Python names imported into a module and imported again from it, typically a package's `__init__.py`. Such a dependency targets the defining file and lists the re-exporting files it went through in `via`; an import of a name the barrel declares itself, or of a whole module (`import * as ns`), stays on the barrel. Re-export statements are dependencies of their own (`re_export`), followed the same way.

Known limits: aliases defined only in bundler configuration (Vite `resolve.alias`, webpack, SvelteKit `kit.alias`) and `extends` of package presets (`@tsconfig/svelte`) are not read, so such aliases show up as external packages; Rust crates whose Cargo name differs from their directory are not found by name; `mod x;` declarations are not counted as dependencies; `.svelte`, `.vue`, `.jsx`, `.tsx` and `.mjs` files are resolved as targets but not analysed. A JavaScript name imported and then exported separately (`import { A } from './a'; export { A }`) is not followed. Following adds direct edges past barrels, so the number of elementary cycles can grow while the set of tightly coupled files stays the same.

## Differences from tech-debt-insights

- Java imports record the imported name; previously the target was always empty.
- JavaScript and TypeScript find `require` calls nested inside other calls, and ignore `require()` without a string argument. TypeScript `import x = require('y')` is recorded.
- Rust structs and enums no longer list themselves as a type usage; genuine self-references such as `Box<Node>` are kept.
- An empty input gives `null` statistics instead of crashing.
- Git log headers must carry a full commit hash, so a file named `commitlint.config.js` is no longer read as a header, and paths without a dot are no longer at risk of being filtered.
- Graph nodes carry a `tightly_coupled` flag instead of a colour, so the old mismatched legend is gone.
- Output is deterministic: ties are ordered by name, cycles start at their smallest member, and layouts are seeded.
- Statistics fields are named `minimum`, `maximum`, `first_quartile`, `median` and `third_quartile`; the duplicate `percentile2` is gone.
- Dependencies link files to files. Previously targets were raw import text and type usages linked type names, so the graph mixed three kinds of nodes and import cycles between files could not be detected.
- Counts in the report are distinct files: two files linked by several imports or type usages count once.
- Dependency fields are `source`, `target`, `kind` and, when re-exports were followed, `via`.
