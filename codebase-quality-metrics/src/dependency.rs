use serde::Serialize;

/// A directed link found in source code.
///
/// For import-like kinds the source is the file path (relative to the analysed
/// root) and the target is the raw import text as written, e.g. `os`,
/// `'./module'` or `crate::{a, b}`. Targets are not resolved to files.
///
/// For [`DependencyKind::TypeUsage`] both ends are type names: the declaring
/// class, struct or enum, and a type it mentions.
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
    /// A type mentioned inside a Java class/interface or a Rust struct/enum.
    TypeUsage,
}
