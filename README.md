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
cargo run --release -- graph-html path/to/repository --output graph.html
cargo run --release -- insights path/to/repository --top 20
git -C path/to/repository log --name-only --pretty=format:"commit %H" | cargo run --release -- commits - --top 20
```

`commits` leaves out assets, lock files and configuration by default; pass `--keep-all-files` to keep them, and `--repository path/to/repository` to drop files that no longer exist there (deleted, or renamed away). `insights` runs `git log` in the directory itself; pass `--log` to use a log produced elsewhere. `graph-html` writes one self-contained HTML page with nothing to download, so it opens offline or as a CI artifact. `analyses` prints what each file imports and declares before resolution, which helps explain an unexpected external or unresolved import. `rusty-bob --help` prints the sections below, from "What it measures" on; `-h` gives the short summary.

<!-- cli-help:start: from here to cli-help:end, shown by `rusty-bob --help` -->

## What it measures

- **Dependencies**: imports and type usages found with tree-sitter in Java, JavaScript, TypeScript, Python and Rust files, Svelte components and HTML pages (`.java`, `.js`, `.jsx`, `.mjs`, `.cjs`, `.ts`, `.tsx`, `.mts`, `.cts`, `.py`, `.rs`, `.svelte`, `.html`, `.htm`), resolved to the files that define them. Each has a kind: `import`, `require`, `dynamic_import` (`import()`, loaded on demand), `re_export`, `use`, `module_declaration`, `type_usage`, or `reference` (a file used by its path: what an HTML page loads, what Rust embeds with `include_str!`, what a configuration file names). Imports of anything outside the tree are listed separately as external, by package; imports that look local but match no file are listed as unresolved.
- **Entry points**: files that run without being imported, such as framework routes, tests, configuration and scripts, and the dependencies frameworks make without an import, such as a page on its layout (see "How entry points and dead files are found").
- **Complexity**: for every function, method, closure and lambda, its length and its cyclomatic and cognitive complexity (see "How complexity is measured").
- **Typing**: for every function signature, which parameter and return types are missing or dynamic (`Any`, `any`, `Object`, `dyn Any`), whether other files can call the function, and the casts and checker suppressions in each file (see "How typing is measured").
- **Report**: files ranked by how many distinct files they depend on and are depended on by, the minimum, maximum, average, quartiles and median of those counts, the tightly coupled groups (files caught in dependency cycles with each other, with what remains once dependencies between a module and its parent module are set aside), the external packages ranked by how many files import them, the unresolved imports, the complexity rankings: functions by cyclomatic and by cognitive complexity, files by total complexity, with statistics over all functions, and the typing ranking: files by weakly typed public slots × the files depending on them, with the shares of weak slots overall and in what files actually use from each other, the UI components ranked by reuse, with those rendered from one place only, those never rendered and the external ones (see "How components and duplication are measured"), the blocks of markup repeated across the codebase, and the dead files: those nothing depends on that are not entry points (`unreferenced_files`), and those only dead code reaches (`unreachable_files`).
- **Graph**: the file dependency graph as nodes and edges, each node flagged when it belongs to a strongly connected component, with positions from a seeded force-directed layout.
- **Graph report**: an interactive page drawing that graph, plus a second one of the files and the external packages they import. Files are coloured by community (files that import each other more than the rest) or by directory, sized by how many files import them, and tightly coupled files can be singled out. Hovering a file highlights what it imports and what imports it; clicking it lists both; search finds a file or package by name. The layout is refined with ForceAtlas2 when the page opens, the same on every open, and can be animated live.
- **Commits**: from `git log --name-only --pretty=format:"commit %H"`, how often each file changed, a commits × most-changed-files matrix, and the network of files changed together.
- **Insights**: dependencies, complexity and typing combined with history. Hotspots are files ranked by incoming dependencies × changes; complexity hotspots are files whose complicated code keeps changing, ranked two ways: by changes × the file's total cyclomatic complexity, which grows with the file's size, and by changes × its most complex function's cyclomatic complexity, which singles out tangled code whatever the file's size; typing hotspots are files ranked by changes × their typing penalty (weak public slots × dependents), since a changing API whose signatures the checker cannot verify breaks its callers silently; hidden couplings are pairs of source files changed together in at least 3 commits without either depending on the other, with a strength (the share of the less changed file's commits they share). Only files that exist in the tree count, and commits touching more than 50 files (reformatting, renames) are left out of co-change counts.

## Reading the results

Tried on seven unrelated projects (Rust, TypeScript and Python; 7 to 47 source files; 1 to over 1,000 commits): every import resolved, and all commands together ran in under a second per project. What the results showed:

- **The most depended-on files are the foundations.** The top of `incoming_dependencies` is what a maintainer would name as the core: the domain types of a music library (pitch, duration), the shared types and error module of an analysis library, the model of a Python tool.
- **The files with the most outgoing dependencies are the "god modules"**, especially when they are also among the most changed: in one application, the file depending on the most others (29 files) was also the most changed (31 commits).
- **External packages are accurate**: they list what the code actually relies on, ranked by how many files import each one.
- **The value is in combining dependencies with change history**, which the `insights` command does:
  - **Hotspots**, files both heavily depended on and frequently changed (incoming dependencies × changes), pick out exactly the files to worry about: a query module with 7 dependents changed in 19 commits, an application module with 12 dependents changed in 31.
  - **Hidden coupling**, files that often change together without depending on each other, reveals real design issues: three sibling query modules changed together in 7 commits without importing each other, which suggests a missing shared abstraction.
- **Weak typing only matters where it is consumed.** In two Python tools, 61% and 29% of all signature slots were weak, yet almost all of them sat in test files nothing imports; weighted by dependents, the share fell to 0% and 0.3%, and the ranking named the one public function, used by two files, that took an untyped database connection. In a third-party Python codebase with 75% weak slots, the weighted share stayed at 61% and the ranking put first the untyped modules other files import. In Rust, the only finding was the `as_any_mut` downcasting hook of a trait used by five files. Fully typed TypeScript, Java and Rust codebases scored 0.

## How complexity is measured

Each function, method, closure and lambda is measured on its own; nested ones do not add to the function containing them. Names are qualified by what encloses them (`Board::new`, `Parser.parse`, `outer.<lambda>`).

- **Cyclomatic complexity** (McCabe) counts the paths through a function: 1, plus one for each `if` and `else if`, loop, `catch`/`except`, ternary, logical operator (`&&`, `||`, `??`, `and`, `or`) and comprehension filter, and one per `case` other than `default` or `case _` (a Rust `match` with n arms adds n − 1).
- **Cognitive complexity** (SonarSource) measures how hard a function is to read: each `if`, loop, `switch`/`match`, `catch` and ternary adds 1 plus how deeply it is nested; each `else if`, `else` and labelled `break`/`continue` adds 1; each run of identical logical operators adds 1 (`a && b && c` is 1, `a && b || c` is 2).

The two disagree usefully: a flat `match` with 40 arms has a high cyclomatic but a low cognitive complexity, deeply nested conditions the reverse. Code inside Rust macros is not seen, and generated or vendored files count like any other.

## How typing is measured

A slot is a parameter or return type position in a function, method or method signature (interface, trait, abstract or overload). TSX is measured as TypeScript, and a Svelte component as TypeScript when its script is `lang="ts"`; JSX and other Svelte components, like JavaScript, have no slots. Closures, lambdas and callbacks have none, since their types are inferred, and neither do `self`, `cls` or Java receiver parameters. A slot is weak when:

- **missing**: it has no type and the language infers none. That is every Python parameter and return type (except the return of `__init__`), every TypeScript parameter without a type or default value (implicitly `any`), and the return type of a TypeScript signature without a body. TypeScript infers the return type of a function with a body, Rust treats a missing one as `()`, and Java requires every type.
- **dynamic**: its type switches checking off, alone or nested (`Dict[str, Any]`, `Promise<any>`, `Map<String, Object>`, `Box<dyn Any>`). That covers Python `Any`, TypeScript `any`, Java `Object` (every use needs an unchecked cast) and Rust `dyn Any`. Python `object` and TypeScript `unknown` are not dynamic: they force the code to check the type before use.

TypeScript functions passed as arguments or assigned to a typed variable take their parameter types from the context, so only declarations, methods, and functions assigned to an untyped variable, class field or default export are measured. JavaScript has no annotations and is not measured.

A function is public when other files can call it: in Python, a name without a leading underscore (dunders included) outside functions and private classes; in Java, anything not `private` outside method bodies and anonymous classes; in TypeScript, exported or `declare`d declarations and the non-`private` members of exported classes and interfaces; in Rust, `pub` items, methods of `pub` traits and trait implementations, outside private inline modules.

Each file's **penalty** is its weak public slots × its dependents, the distinct files using it directly. `mod` declarations and re-export statements are not counted as uses, since they pass names on without using them. An untyped public function leaves every caller without the checker's help, while an untyped helper only affects its own file, and code nothing depends on (tests, scripts, entry points) carries no penalty. Callers that annotate their own signatures stop the uncertainty from going further, so the penalty counts direct dependents only; `transitive_dependents` shows how far it could spread through unannotated code. For the same reason, `consumed_weak_share` (weak public slots × dependents over public slots × dependents) describes a codebase better than the plain `weak_share`, in which untyped tests weigh as much as the core.

Escape hatches are listed but not part of the penalty, since they stay inside a body: Python `cast()` and `# type: ignore`, TypeScript `as any`, `<any>` and `@ts-ignore`, `@ts-expect-error`, `@ts-nocheck`, Java casts to reference types and `@SuppressWarnings("unchecked")`, and Rust `transmute`. Non-null assertions (`value!`) are not counted: they concern nullability, not types, and are common in well-typed code. Fields, properties and local variables are not measured, nor bare generic types such as Python `dict` or Java's raw `List`.

## How imports are resolved

Resolution works from file paths and declarations, plus the path aliases of `tsconfig.json`/`jsconfig.json` files, the packages of `package.json` files and the crates of `Cargo.toml` files; no other build configuration (`sys.path`, Maven or Gradle source sets) is read.

- **Python**: relative imports start from the importing file's package. Absolute imports match modules under any directory that could be a source root (the tree root, `src/`, …), preferring roots that contain the importing file. `from package import name` resolves to `package/name.py` when `name` is a submodule, else to the package itself.
- **Java**: fully qualified names come from `package` declarations and top-level types, so any source layout works. `import a.b.*` links to every file of package `a.b`. Type usages resolve through single-type imports, then the file's own package, then on-demand imports.
- **JavaScript, TypeScript and Svelte**: relative specifiers follow Node and TypeScript lookup (`./x` → `x.ts`, `x.tsx`, …, `x/index.ts`; `./x.js` → `x.ts`, `x.tsx` or `x.d.ts`), and bundler suffixes such as `?raw` are ignored. Bare specifiers go through the path aliases of the nearest `tsconfig*.json` or `jsconfig.json`: `compilerOptions.paths`, and `baseUrl`, following relative `extends` (including SvelteKit's generated `.svelte-kit/tsconfig.json`). A directory with a `svelte.config.*` also gets SvelteKit's `$lib` → `src/lib`, and one with a `docusaurus.config.*` Docusaurus's `@site` → itself, when no configuration maps them, so a fresh clone works too. SvelteKit's generated `./$types` lead nowhere, without being unresolved. `import()` with a fixed specifier resolves like `import`; one built at run time (``import(`./${name}`)``) is not seen. A specifier naming a package of the tree by its `package.json` `name`, as workspaces link a monorepo's packages (`@scope/ui`, `@scope/ui/button`), resolves to its source: through `exports`, whose conditions are all tried in the order written but with build output (`dist/`, `build/`, `out/`) last, then `source`, `types`, `module` and `main`, then `src/index`; without `exports`, a subpath is a file of the package. A package enclosing the importing file wins over a same-named one elsewhere, and one whose entry points lead to no file of the tree is unresolved. Anything else is an external package.
- **HTML**: references (`<script src>`, `<link href>`, `src` and `srcset` of media, `<video poster>`, `<a href>`) are URLs. Relative ones are looked up from the page; `/x`, from the site root, is looked up from the page's directory and each one above it, nearest first, each also with its `public/` and `static/` folders, which development servers serve from the root. A URL from the root that matches no file leads nowhere without being unresolved, since the server may answer it as a route. A URL with a host is an external package named after the host; templated values (`{{ }}`, `{% %}`, `%PUBLIC_URL%`) are skipped. Inline `<script>` blocks are analysed as JavaScript, each on its own.
- **Rust**: each package (a directory with `Cargo.toml`, or with a `src/` holding `lib.rs` or `main.rs`) has its `src/` module tree, imported by its crate name from `Cargo.toml` (`[lib] name`, else `[package] name`), or by its directory name when there is no manifest. Its `tests/`, `examples/`, `benches/` and `src/bin/` are module trees whose top-level files are crate roots of their own, so `mod common;` in a test reaches `tests/common/mod.rs`. Files `Cargo.toml` names as targets (`[lib] path`, `[[bin]] path`, `[[example]]`, `[[test]]`, `[[bench]]`) and build scripts are crate roots too, with the modules their `mod` declarations lead to, and `#[path = "…"]` on a `mod` is followed. `include_str!`, `include_bytes!` and `include!` of a literal path are references to that file. Paths resolve through `crate::`, `self::`, `super::` (inline `mod` blocks taken into account), child modules, names in scope (`use Kind::*` after `use crate::a::Kind`, or with `Kind` an enum or inline module of the file) and the tree's crates; `mod x;` declarations are dependencies too (`module_declaration`). Type usages resolve through `use` declarations, glob imports and qualified paths.

**Re-exports** are followed to the file that defines the imported name: JavaScript/TypeScript barrels (`export { A } from './a'`, `export * from './b'`), Rust `pub use` (including globs), and Python names imported into a module and imported again from it, typically a package's `__init__.py`. Such a dependency targets the defining file and lists the re-exporting files it went through in `via`; an import of a name the barrel declares itself, or of a whole module (`import * as ns`), stays on the barrel. Re-export statements are dependencies of their own (`re_export`), followed the same way.

Configuration files (`*.config.*`, `.*rc.*`) name files as strings (`input: './server/app.ts'`, `setupFiles: ['./test/setup.ts']`): each relative path written in full is a reference, which leads nowhere when no file matches, since it may be an output.

Known limits: aliases defined only in bundler configuration (Vite `resolve.alias`, webpack, SvelteKit `kit.alias`) and `extends` of package presets (`@tsconfig/svelte`) are not read, so such aliases show up as external packages; the code of a Svelte component is that of its `<script>` blocks (not functions written in its markup, such as inline event handlers, nor scripts inside `<svelte:head>`), while its markup is read for components and duplication only; `.vue` files are resolved as targets but not analysed.

## How components and duplication are measured

A **component** is rendered by a tag whose name starts with a capital letter or is dotted, in JSX/TSX (`<Card>`, `<Icons.Close>`, `<motion.div>`) and in Svelte markup (`<Card>`, `<Select.Root>`, `<svelte:component this={Card}>`); lowercase and dashed tags are HTML or custom elements. Each such tag is resolved like an import of its name: through the file's imports and the re-exports they lead to, to the file defining it (`import * as Card` then `<Card.Root>` is `Root` of that module), or to an external package. A name bound in the file itself, such as a prop (`let { icon: Icon } = $props()`), a parameter or an `{#each}` item, is local: what it renders is decided by the caller. A component defined in the file renders that definition, even beside an imported type of the same name.

A Svelte component defines one component, named after its file. A JavaScript or TypeScript file defines each capitalised top-level function, class or constant whose body holds JSX, seen through wrappers such as `memo()` and `forwardRef()`, under its own name and the names it is exported as; an anonymous default export is named after the file.

From these, the report ranks the components of the tree by the files rendering them, then by their usages, and lists those rendered from one place only (abstractions not reused, or splitting a large component), those defined but never rendered with the files importing them (none suggests dead code; some suggest a component passed as a value, as to a router), and the components of external packages by the files rendering them. Components of entry points, such as pages, layouts and stories, are rendered by their framework and are not listed as unrendered.

**Duplication** compares subtrees of markup, in JSX/TSX, Svelte and HTML. Each element is fingerprinted twice: by its **structure** (tags, attribute names, nesting, and control flow such as `{#each}` or `{items.map(…)}`), so that copies differing only in texts, attribute values and expressions match, and by its **exact** text, whitespace aside. Subtrees of at least 4 elements over at least 3 lines are kept, the size of a dialog body with two buttons; the drawing elements of an inline `<svg>` are not compared, since icons share their shapes. Subtrees of one structure form a group, unless each sits in a copy of one larger group, which is then reported instead. Groups come largest saving first (elements × copies beyond the first), identical copies first among equals.

## How entry points and dead files are found

A file nothing imports may still run: a framework loads it by its place, a tool by its name. These **entry points** are recognised by convention, the first that applies giving the kind:

- **`route` and `framework`**, from a framework's configuration file, in the directory holding it. SvelteKit (`svelte.config.*` beside `src/routes/` or `src/app.html`): `+page`, `+layout`, `+error` and `+server` files and their `load` modules, and `src/hooks*`, `src/params/`, `src/service-worker*` and `src/app.html`. Next.js (`next.config.*`): the special files of `app/` (`page`, `layout`, `loading`, `error`, `route`, metadata images…), everything under `pages/`, `middleware` and `instrumentation`, in `src/` or not. React Router and Remix (`react-router.config.*`, `remix.config.*`): `app/root`, `app/routes/*`, `app/routes/*/route`, `app/routes.*` and `app/entry.*`. Docusaurus (`docusaurus.config.*`): `src/pages/`, `src/theme/` and `sidebars.*`. Service workers (`service-worker.*`, `sw.*`) anywhere.
- **`page`**: HTML pages, and files under `public/` or `static/`, served as they are.
- **`test`**: `*.test.*`, `*.spec.*`, `test_*.py`, `*_test.py`, `conftest.py`, test setup files, and files under `tests/`, `test/`, `__tests__/`, `__mocks__/`, `e2e/` or `spec/`.
- **`story`**: `*.stories.*` and `*.story.*`.
- **`configuration`**: `*.config.*`, `.*rc.*`, `setup.py`, `manage.py`, `noxfile.py`.
- **`type_declaration`**: `*.d.ts`, `*.d.mts`, `*.d.cts`.
- **`crate`**: Rust `main.rs`, `lib.rs`, `build.rs`, files under `bin/`, `examples/` or `benches/`, and the targets `Cargo.toml` names.
- **`package`**: Python `__init__.py` and `__main__.py`; the files a `package.json` exposes through `exports` (all conditions, and every file a wildcard such as `"./*": "./src/*.js"` matches), `main` and the like; a package's `src/main` or `src/index`, where bundlers start; a SvelteKit library's `src/lib/index`.
- **`script`**: files a `package.json` runs from `scripts` or `bin`, executables (a `#!` line, Python's `if __name__ == "__main__"`), and files under `scripts/`, `bin/`, `tools/`, `entrypoints/` (Vite Ruby) or `packs/` (Webpacker).

Frameworks also make **dependencies without an import**, listed apart as `framework_dependencies` so that every page leaning on the root layout does not skew the rankings: a SvelteKit page or layout on its `load` modules, a page or error page on its nearest layout (or the one an `@` reset names: `+page@.svelte` the root, `+page@(app).svelte` that of `(app)`), a layout on its parent's; a Next.js page, loading or error file on its nearest layout, a layout on its parent's, a `pages/` page on `_app` and `_document`; a React Router route on the root.

A file is **unreferenced** when no file depends on it, by import or by a framework's convention, and it is no entry point; importing a name through a barrel uses the barrel too. A file is **unreachable** when files depend on it but no entry point reaches it through them, such as files that only use each other; with no entry point in the tree, nothing is. Java files are left out, since classes of one package use each other without an import. A file loaded through a path built at run time, a shell script or a tool's configuration in another language is not seen, so each listed file is a lead to check rather than a verdict.

<!-- cli-help:end -->

## License

[MIT](LICENSE)
