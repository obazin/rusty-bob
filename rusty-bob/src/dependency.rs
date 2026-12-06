use serde::Serialize;

/// A file depending on another file of the same tree. Both ends are paths
/// relative to the analysed root; `kind` says how the dependency was found.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct Dependency {
    pub source: String,
    /// The file defining what is imported: re-exports are followed through.
    pub target: String,
    pub kind: DependencyKind,
    /// The re-exporting files the import went through, nearest first: an
    /// import from a barrel `index.ts` or a package `__init__.py` targets the
    /// defining file and lists the barrel here.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub via: Vec<String>,
}

impl Dependency {
    pub fn new(source: impl Into<String>, target: impl Into<String>, kind: DependencyKind) -> Self {
        Self {
            source: source.into(),
            target: target.into(),
            kind,
            via: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyKind {
    /// Python `import a`, Java `import a.B;`, JavaScript/TypeScript `import … from 'a'`.
    Import,
    /// Python `from a import b`.
    FromImport,
    /// CommonJS `require('a')`.
    Require,
    /// JavaScript/TypeScript `import('a')`: the module is loaded on demand.
    DynamicImport,
    /// A file used by its path rather than imported: one an HTML page loads
    /// (`<script src>`, `<link href>`, `<img src>`…), one Rust embeds
    /// (`include_str!`), or one a configuration file names (`input:
    /// './server/app.ts'`).
    Reference,
    /// A file a framework uses by convention, without an import: a SvelteKit
    /// or Next.js page rendered inside its layout, a page's `load` file, a
    /// React Router route inside the root.
    Framework,
    /// Rust `use a::b;`.
    Use,
    /// JavaScript/TypeScript `export … from './a'`, Rust `pub use a::b;`.
    ReExport,
    /// Rust `mod a;`: a module declaring its child module's file.
    ModuleDeclaration,
    /// A type mentioned inside a Java type declaration or a Rust struct/enum,
    /// resolved to the file declaring that type.
    TypeUsage,
}

impl DependencyKind {
    /// Whether the target is loaded with the source rather than on demand.
    /// A cycle through an on-demand import does not tie files together: such
    /// imports are often there to break one.
    pub fn is_static(self) -> bool {
        self != Self::DynamicImport
    }
}
