# rusty-bob

Coupling and change-history metrics for a codebase, as pure Rust functions. It started as a port of the domain logic of [tech-debt-insights](https://github.com/obazin/tech-debt-insights) (Python), without its web API, sessions or storage, and with its rendering replaced by plain data.

## Workspace

- `rusty-bob`: the library. Nothing in it touches the filesystem, the network or a clock: it takes source code as bytes and git history as text, and returns data that implements `serde::Serialize`.
- `rusty-bob-cli`: the `rusty-bob` binary. It walks a directory (respecting `.gitignore`, skipping hidden paths) or reads a git log, calls the library and prints JSON.

## Usage

Enter the dev shell with `direnv allow` (or `nix develop`), then:

```sh
cargo run --release -- analyses path/to/repository
cargo run --release -- dependencies path/to/repository
cargo run --release -- report path/to/repository --top 20
cargo run --release -- graph path/to/repository --seed 0
cargo run --release -- insights path/to/repository --top 20
git -C path/to/repository log --name-only --pretty=format:"commit %H" | cargo run --release -- commits - --top 20
```

`commits` leaves out assets, lock files and configuration by default; pass `--keep-all-files` to keep them, and `--repository path/to/repository` to drop files that no longer exist there (deleted, or renamed away). `insights` runs `git log` in the directory itself; pass `--log` to use a log produced elsewhere. `analyses` prints what each file imports and declares before resolution, which helps explain an unexpected external or unresolved import. `rusty-bob --help` prints the sections below, from "What it measures" on; `-h` gives the short summary.

<!-- cli-help:start: from here to cli-help:end, shown by `rusty-bob --help` -->

## What it measures

- **Dependencies**: imports and type usages found with tree-sitter in Java, JavaScript, TypeScript, Python and Rust files (`.java`, `.js`, `.ts`, `.py`, `.rs`), resolved to the files that define them. Imports of anything outside the tree are listed separately as external, by package; imports that look local but match no file are listed as unresolved.
- **Complexity**: for every function, method, closure and lambda, its length and its cyclomatic and cognitive complexity (see "How complexity is measured").
- **Report**: files ranked by how many distinct files they depend on and are depended on by, the minimum, maximum, average, quartiles and median of those counts, the tightly coupled groups (files caught in dependency cycles with each other, with what remains once dependencies between a module and its parent module are set aside), the external packages ranked by how many files import them, the unresolved imports, and the complexity rankings: functions by cyclomatic and by cognitive complexity, files by total complexity, with statistics over all functions.
- **Graph**: the file dependency graph as nodes and edges, each node flagged when it belongs to a strongly connected component, with positions from a seeded force-directed layout.
- **Commits**: from `git log --name-only --pretty=format:"commit %H"`, how often each file changed, a commits × most-changed-files matrix, and the network of files changed together.
- **Insights**: dependencies and complexity combined with history. Hotspots are files ranked by incoming dependencies × changes; complexity hotspots are files whose complicated code keeps changing, ranked two ways: by changes × the file's total cyclomatic complexity, which grows with the file's size, and by changes × its most complex function's cyclomatic complexity, which singles out tangled code whatever the file's size; hidden couplings are pairs of source files changed together in at least 3 commits without either depending on the other, with a strength (the share of the less changed file's commits they share). Only files that exist in the tree count, and commits touching more than 50 files (reformatting, renames) are left out of co-change counts.

## Reading the results

Tried on seven unrelated projects (Rust, TypeScript and Python; 7 to 47 source files; 1 to over 1,000 commits): every import resolved, and all commands together ran in under a second per project. What the results showed:

- **The most depended-on files are the foundations.** The top of `incoming_dependencies` is what a maintainer would name as the core: the domain types of a music library (pitch, duration), the shared types and error module of an analysis library, the model of a Python tool.
- **The files with the most outgoing dependencies are the "god modules"**, especially when they are also among the most changed: in one application, the file depending on the most others (29 files) was also the most changed (31 commits).
- **External packages are accurate**: they list what the code actually relies on, ranked by how many files import each one.
- **The value is in combining dependencies with change history**, which the `insights` command does:
  - **Hotspots**, files both heavily depended on and frequently changed (incoming dependencies × changes), pick out exactly the files to worry about: a query module with 7 dependents changed in 19 commits, an application module with 12 dependents changed in 31.
  - **Hidden coupling**, files that often change together without depending on each other, reveals real design issues: three sibling query modules changed together in 7 commits without importing each other, which suggests a missing shared abstraction.

## How complexity is measured

Each function, method, closure and lambda is measured on its own; nested ones do not add to the function containing them. Names are qualified by what encloses them (`Board::new`, `Parser.parse`, `outer.<lambda>`).

- **Cyclomatic complexity** (McCabe) counts the paths through a function: 1, plus one for each `if` and `else if`, loop, `catch`/`except`, ternary, logical operator (`&&`, `||`, `??`, `and`, `or`) and comprehension filter, and one per `case` other than `default` or `case _` (a Rust `match` with n arms adds n − 1).
- **Cognitive complexity** (SonarSource) measures how hard a function is to read: each `if`, loop, `switch`/`match`, `catch` and ternary adds 1 plus how deeply it is nested; each `else if`, `else` and labelled `break`/`continue` adds 1; each run of identical logical operators adds 1 (`a && b && c` is 1, `a && b || c` is 2).

The two disagree usefully: a flat `match` with 40 arms has a high cyclomatic but a low cognitive complexity, deeply nested conditions the reverse. Code inside Rust macros is not seen, and generated or vendored files count like any other.

## How imports are resolved

Resolution works from file paths and declarations, plus the path aliases of `tsconfig.json`/`jsconfig.json` files and the crate names of `Cargo.toml` files; no other build configuration (`sys.path`, Maven or Gradle source sets) is read.

- **Python**: relative imports start from the importing file's package. Absolute imports match modules under any directory that could be a source root (the tree root, `src/`, …), preferring roots that contain the importing file. `from package import name` resolves to `package/name.py` when `name` is a submodule, else to the package itself.
- **Java**: fully qualified names come from `package` declarations and top-level types, so any source layout works. `import a.b.*` links to every file of package `a.b`. Type usages resolve through single-type imports, then the file's own package, then on-demand imports.
- **JavaScript and TypeScript**: relative specifiers follow Node and TypeScript lookup (`./x` → `x.ts`, `x.tsx`, …, `x/index.ts`; `./x.js` → `x.ts`), and bundler suffixes such as `?raw` are ignored. Bare specifiers go through the path aliases of the nearest `tsconfig*.json` or `jsconfig.json`: `compilerOptions.paths`, and `baseUrl`, following relative `extends` (including SvelteKit's generated `.svelte-kit/tsconfig.json`). A directory with a `svelte.config.*` also gets SvelteKit's `$lib` → `src/lib` when no configuration maps it, so a fresh clone works too. Anything else is a package.
- **Rust**: each package (a directory with `Cargo.toml`, or with a `src/` holding `lib.rs` or `main.rs`) has its `src/` module tree, imported by its crate name from `Cargo.toml` (`[lib] name`, else `[package] name`), or by its directory name when there is no manifest. Its `tests/`, `examples/`, `benches/` and `src/bin/` are module trees whose top-level files are crate roots of their own, so `mod common;` in a test reaches `tests/common/mod.rs`. Paths resolve through `crate::`, `self::`, `super::` (inline `mod` blocks taken into account), child modules and the tree's crates; `mod x;` declarations are dependencies too (`module_declaration`). Type usages resolve through `use` declarations, glob imports and qualified paths.

**Re-exports** are followed to the file that defines the imported name: JavaScript/TypeScript barrels (`export { A } from './a'`, `export * from './b'`), Rust `pub use` (including globs), and Python names imported into a module and imported again from it, typically a package's `__init__.py`. Such a dependency targets the defining file and lists the re-exporting files it went through in `via`; an import of a name the barrel declares itself, or of a whole module (`import * as ns`), stays on the barrel. Re-export statements are dependencies of their own (`re_export`), followed the same way.

Known limits: aliases defined only in bundler configuration (Vite `resolve.alias`, webpack, SvelteKit `kit.alias`) and `extends` of package presets (`@tsconfig/svelte`) are not read, so such aliases show up as external packages; `.svelte`, `.vue`, `.jsx`, `.tsx` and `.mjs` files are resolved as targets but not analysed. A JavaScript name imported and then exported separately (`import { A } from './a'; export { A }`) is not followed.

<!-- cli-help:end -->

## License

[MIT](LICENSE)
