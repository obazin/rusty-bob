use serde::Serialize;

/// A file depending on another file of the same tree. Both ends are paths
/// relative to the analysed root; `kind` says how the dependency was found.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct Dependency {
    pub source: String,
    pub target: String,
    pub kind: DependencyKind,
}

impl Dependency {
    pub fn new(source: impl Into<String>, target: impl Into<String>, kind: DependencyKind) -> Self {
        Self {
            source: source.into(),
            target: target.into(),
            kind,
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
    /// Rust `use a::b;`.
    Use,
    /// A type mentioned inside a Java type declaration or a Rust struct/enum,
    /// resolved to the file declaring that type.
    TypeUsage,
}
