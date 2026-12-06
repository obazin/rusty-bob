//! What one source file declares and refers to, before anything is resolved to files.

use std::path::Path;

use serde::Serialize;

use crate::dependency::DependencyKind;

/// A source language this crate can analyse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Java,
    /// JavaScript, JSX included.
    JavaScript,
    TypeScript,
    /// TypeScript with JSX, which needs a grammar of its own: `<T>value` is
    /// an element there, not a type assertion.
    Tsx,
    /// Svelte components, analysed through their `<script>` blocks.
    Svelte,
    /// HTML pages: the files they reference and their inline scripts.
    Html,
    Python,
    Rust,
}

impl Language {
    /// Maps a file extension, without the leading dot, to a supported language.
    pub fn from_extension(extension: &str) -> Option<Self> {
        match extension {
            "java" => Some(Self::Java),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "svelte" => Some(Self::Svelte),
            "html" | "htm" => Some(Self::Html),
            "py" => Some(Self::Python),
            "rs" => Some(Self::Rust),
            _ => None,
        }
    }

    /// Maps a path to a supported language by its extension. Does not touch the filesystem.
    pub fn from_path(path: &Path) -> Option<Self> {
        path.extension()
            .and_then(|extension| extension.to_str())
            .and_then(Self::from_extension)
    }
}

/// Everything dependency resolution needs to know about one source file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileAnalysis {
    /// Path relative to the analysed root, with `/` separators.
    pub path: String,
    pub language: Language,
    /// Java `package` declaration, if any.
    pub package: Option<String>,
    pub imports: Vec<Import>,
    /// Top-level names this file defines: Java types; Rust types, traits,
    /// functions, constants and statics; Python classes, functions and
    /// assigned names; JavaScript/TypeScript declarations, plus `default`
    /// when the file has a default export.
    pub declarations: Vec<String>,
    pub type_usages: Vec<TypeUsage>,
    /// Every function, method, closure and lambda, in document order.
    pub functions: Vec<FunctionMetrics>,
    /// How strongly function signatures are typed; `None` for JavaScript,
    /// which has no type annotations, and for Svelte components whose
    /// scripts are JavaScript.
    pub typing: Option<TypingMetrics>,
    /// UI components rendered by this file (`<Card />`), in document order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub component_usages: Vec<ComponentUsage>,
    /// UI components this file defines: the component of a Svelte file,
    /// React-style components of JavaScript and TypeScript files.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<ComponentDefinition>,
    /// Markup subtrees large enough to be worth factoring out, to find
    /// repeated blocks; a parent comes before its children. Left out of the
    /// serialized analysis: hashes mean nothing to a reader.
    #[serde(skip)]
    pub fingerprints: Vec<Fingerprint>,
    /// Whether the file runs as a program of its own: a `#!` line, Python's
    /// `if __name__ == "__main__":`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub executable: bool,
}

/// A markup subtree, hashed so that copies of it can be found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint {
    /// Tags, attribute names and nesting: copies differing only in texts,
    /// attribute values and expressions share it.
    pub structure: u64,
    /// The text without whitespace.
    pub exact: u64,
    pub line: usize,
    pub end_line: usize,
    pub element_count: usize,
    /// The index, in the same file's fingerprints, of the nearest enclosing subtree.
    pub parent: Option<usize>,
}

/// A component rendered in markup: a JSX element or Svelte tag naming a
/// component rather than an HTML element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComponentUsage {
    /// As written: `Card`, `Icons.Close`, `item.icon`.
    pub name: String,
    pub line: usize,
    /// The first name segment is bound inside the file by something other
    /// than an import or a top-level declaration: a parameter or local
    /// variable of an enclosing function, a `{#each}` item, a `let:`
    /// directive… It then names whatever was passed in, not a known component.
    pub bound_locally: bool,
}

/// A component defined by a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComponentDefinition {
    /// The declared name; for a Svelte component or an anonymous default
    /// export, the file name up to its first `.`.
    pub name: String,
    pub line: usize,
    /// The other names it goes by: `default`, its own name when exported,
    /// the aliases of `export { Name as Alias }`, and the constants wrapping
    /// it (`const Memo = memo(Name)`).
    pub exports: Vec<String>,
}

/// How strongly the function signatures of one file are typed.
///
/// A slot is a parameter or return type position of a function, method or
/// method signature. Closures and lambdas have none: their types are inferred.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct TypingMetrics {
    pub slot_count: usize,
    /// Slots of public functions: what other files see and call.
    pub public_slot_count: usize,
    /// Slots whose type the checker cannot rely on, in document order.
    pub weak_slots: Vec<WeakSlot>,
    /// Casts and checker suppressions inside bodies, in document order.
    pub escape_hatches: Vec<EscapeHatch>,
}

/// A parameter or return type the checker cannot rely on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WeakSlot {
    /// Qualified like [`FunctionMetrics::name`].
    pub function: String,
    pub line: usize,
    /// The parameter as written (`x`, `*args`, `{ a, b }`); `None` for the return type.
    pub parameter: Option<String>,
    pub weakness: Weakness,
    /// Whether other files can call the function.
    pub public: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Weakness {
    /// No annotation where the language does not infer one: Python parameters
    /// and return types, TypeScript parameters (implicitly `any`) and the
    /// return types of TypeScript signatures without a body.
    Missing,
    /// A type that switches checking off, alone or inside another type:
    /// Python `Any`, TypeScript `any`, Java `Object`, Rust `dyn Any`.
    Dynamic,
}

/// A place where the code overrides or silences the type checker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EscapeHatch {
    pub line: usize,
    /// `cast`, `type: ignore`, `as any`, `ts-ignore`,
    /// `ts-expect-error`, `ts-nocheck`, `reference cast`, `unchecked`, `transmute`.
    pub kind: String,
}

/// Size and complexity of one function. Nested functions and closures are
/// measured on their own and do not add to the function containing them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FunctionMetrics {
    /// Qualified by the enclosing types, modules and functions:
    /// `Board::new`, `Parser.parse`, `outer.<lambda>`.
    pub name: String,
    /// First line, counting from 1.
    pub line: usize,
    /// Number of lines, signature included.
    pub length: usize,
    /// McCabe: 1 + the number of decision points.
    pub cyclomatic_complexity: usize,
    /// SonarSource: control flow breaks, weighted by how deeply they are nested.
    pub cognitive_complexity: usize,
}

/// One import statement as written, with the module paths it names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Import {
    /// The imported module as written, e.g. `a.b`, `'./module'`, `crate::{a, b}`.
    pub text: String,
    pub kind: DependencyKind,
    /// One statement can name several paths: `from a import b, c`, `use x::{y, z}`.
    /// A JavaScript statement gives one path per imported name.
    pub paths: Vec<ImportPath>,
}

/// A module path named by an import, split into segments.
///
/// Resolution tries the full path first and falls back to shorter prefixes,
/// so a path may end with an item name (`a.b.SomeClass`, `crate::m::Item`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportPath {
    /// Python `a.b` → `["a", "b"]`; JavaScript `'../x/y'` → `["x", "y"]`;
    /// Rust `super::m` → `["super", "m"]` (Rust keeps `crate`, `self` and `super`).
    pub segments: Vec<String>,
    /// 0 for absolute paths. Otherwise 1 for the importing file's own directory
    /// (Python `.`, JavaScript `./`), plus one per parent (Python `..`, JavaScript `../`).
    pub relative_level: usize,
    /// Imports everything from the path: Python `*`, Java `.*`, Rust `::*`.
    pub wildcard: bool,
    /// The local name given with `as`, if any.
    pub alias: Option<String>,
    /// How many leading segments must name a module for the import to be
    /// valid; prefix fallback stops there. Python `from a.b import c` → 2
    /// (`c` may be a submodule or an attribute); `import a.b` → 2. Zero where
    /// the language does not say.
    pub minimum_segments: usize,
    /// The exported name taken from the module, for languages that keep it
    /// apart from the module path: JavaScript `import { A } from './x'` → `A`,
    /// `import D from './x'` → `default`. `None` for a whole-module import
    /// (`import * as ns`, `import './x'`, `require`). Python and Rust paths end
    /// with the name instead.
    pub item: Option<String>,
    /// The file a declaration names outright, relative to the analysed root
    /// with `/` separators: Rust `#[path = "x.rs"] mod x;`. `None` elsewhere,
    /// where the file follows from the module path.
    pub file: Option<String>,
}

impl ImportPath {
    pub fn absolute(segments: Vec<String>) -> Self {
        Self {
            segments,
            relative_level: 0,
            wildcard: false,
            alias: None,
            minimum_segments: 0,
            item: None,
            file: None,
        }
    }

    /// The name this path brings into scope (or exports, for a re-export):
    /// its alias, else its item, else its last segment.
    pub fn local_name(&self) -> Option<&str> {
        if self.wildcard {
            return None;
        }
        self.alias
            .as_deref()
            .or(self.item.as_deref())
            .or(self.segments.last().map(String::as_str))
    }
}

/// A type mentioned inside a type declaration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TypeUsage {
    /// The class, interface, struct or enum whose body mentions the type.
    pub declaring_type: String,
    /// The type as written, split into path segments: `["Transport"]`, or
    /// `["usb", "Transport"]` for a qualified Rust path.
    pub used_type: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_map_to_languages() {
        assert_eq!(Language::from_extension("java"), Some(Language::Java));
        assert_eq!(Language::from_extension("js"), Some(Language::JavaScript));
        assert_eq!(Language::from_extension("ts"), Some(Language::TypeScript));
        assert_eq!(Language::from_extension("py"), Some(Language::Python));
        assert_eq!(Language::from_extension("rs"), Some(Language::Rust));
        assert_eq!(Language::from_extension("jsx"), Some(Language::JavaScript));
        assert_eq!(Language::from_extension("mjs"), Some(Language::JavaScript));
        assert_eq!(Language::from_extension("cjs"), Some(Language::JavaScript));
        assert_eq!(Language::from_extension("mts"), Some(Language::TypeScript));
        assert_eq!(Language::from_extension("cts"), Some(Language::TypeScript));
        assert_eq!(Language::from_extension("tsx"), Some(Language::Tsx));
        assert_eq!(Language::from_extension("svelte"), Some(Language::Svelte));
        assert_eq!(Language::from_extension("vue"), None);
        assert_eq!(
            Language::from_path(Path::new("src/stores/game.svelte.ts")),
            Some(Language::TypeScript)
        );
        assert_eq!(
            Language::from_path(Path::new("src/types.d.ts")),
            Some(Language::TypeScript)
        );
        assert_eq!(Language::from_path(Path::new(".py")), None);
    }
}
