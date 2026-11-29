//! Java: fully qualified names from `package` declarations and top-level types.

use std::collections::HashMap;

use super::PathResolution;
use crate::analysis::{FileAnalysis, ImportPath, TypeUsage};
use crate::language::Language;

pub(super) struct JavaResolver {
    /// Fully qualified type name → files declaring it.
    types: HashMap<String, Vec<String>>,
    /// Package → files declaring it.
    packages: HashMap<String, Vec<String>>,
}

impl JavaResolver {
    pub(super) fn new(analyses: &[FileAnalysis]) -> Self {
        let mut types: HashMap<String, Vec<String>> = HashMap::new();
        let mut packages: HashMap<String, Vec<String>> = HashMap::new();
        for analysis in analyses
            .iter()
            .filter(|analysis| analysis.language == Language::Java)
        {
            let package = analysis.package.clone().unwrap_or_default();
            for declared_type in &analysis.declared_types {
                types
                    .entry(qualify(&package, declared_type))
                    .or_default()
                    .push(analysis.path.clone());
            }
            packages
                .entry(package)
                .or_default()
                .push(analysis.path.clone());
        }
        Self { types, packages }
    }

    /// `a.b.C` and `a.b.C.member` resolve to the file declaring `a.b.C`;
    /// `a.b.*` to every file of package `a.b`.
    pub(super) fn resolve(&self, path: &ImportPath) -> PathResolution {
        let name = path.segments.join(".");
        if path.wildcard {
            // `import a.b.*` names a package; `import static a.b.C.*` names a type.
            if let Some(files) = self.packages.get(&name).or_else(|| self.types.get(&name)) {
                return PathResolution::Files(files.clone());
            }
        } else {
            for length in (1..=path.segments.len()).rev() {
                if let Some(files) = self.types.get(&path.segments[..length].join(".")) {
                    return PathResolution::Files(files.clone());
                }
            }
        }
        PathResolution::External(package_of(&path.segments))
    }

    /// A simple type name is in scope through a single-type import, its own
    /// package, or an on-demand (`.*`) import, in that order of precedence.
    pub(super) fn resolve_type_usage(
        &self,
        file: &FileAnalysis,
        usage: &TypeUsage,
    ) -> Option<String> {
        let name = usage.used_type.last()?;
        let paths = || file.imports.iter().flat_map(|import| &import.paths);

        if let Some(path) =
            paths().find(|path| !path.wildcard && path.segments.last() == Some(name))
        {
            return match self.resolve(path) {
                PathResolution::Files(files) => files.into_iter().next(),
                PathResolution::External(_) | PathResolution::Unresolved => None,
            };
        }
        let package = file.package.as_deref().unwrap_or_default();
        if let Some(files) = self.types.get(&qualify(package, name)) {
            return files.first().cloned();
        }
        paths()
            .filter(|path| path.wildcard)
            .find_map(|path| self.types.get(&qualify(&path.segments.join("."), name)))
            .and_then(|files| files.first().cloned())
    }
}

fn qualify(package: &str, name: &str) -> String {
    if package.is_empty() {
        name.to_owned()
    } else {
        format!("{package}.{name}")
    }
}

/// The package part of an imported name: segments up to the first capitalised
/// one (`java.util.List` → `java.util`), by Java naming convention.
fn package_of(segments: &[String]) -> String {
    let package: Vec<&str> = segments
        .iter()
        .map(String::as_str)
        .take_while(|segment| !segment.starts_with(char::is_uppercase))
        .collect();
    if package.is_empty() {
        segments.first().cloned().unwrap_or_default()
    } else {
        package.join(".")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::analyze_file;

    fn analyses() -> Vec<FileAnalysis> {
        [
            ("src/main/java/a/A.java", "package a;\nimport b.B;\nimport c.*;\nimport java.util.List;\nclass A { B b; C c; Same s; List<D> d; }"),
            ("src/main/java/a/Same.java", "package a;\nclass Same {}"),
            ("src/main/java/b/B.java", "package b;\nimport static c.C.helper;\nimport c.Missing;\npublic class B {}"),
            ("src/main/java/c/C.java", "package c;\npublic class C {}"),
            ("src/main/java/c/D.java", "package c;\npublic class D {}"),
        ]
        .into_iter()
        .map(|(path, source_code)| analyze_file(Language::Java, source_code.as_bytes(), path))
        .collect()
    }

    #[test]
    fn imports_resolve_by_qualified_name() {
        let analyses = analyses();
        let resolver = JavaResolver::new(&analyses);
        let resolve =
            |file: usize, import: usize| resolver.resolve(&analyses[file].imports[import].paths[0]);
        assert_eq!(
            resolve(0, 0),
            PathResolution::Files(vec!["src/main/java/b/B.java".to_owned()])
        );
        assert_eq!(
            resolve(0, 1),
            PathResolution::Files(vec![
                "src/main/java/c/C.java".to_owned(),
                "src/main/java/c/D.java".to_owned()
            ])
        );
        assert_eq!(
            resolve(0, 2),
            PathResolution::External("java.util".to_owned())
        );
        assert_eq!(
            resolve(2, 0),
            PathResolution::Files(vec!["src/main/java/c/C.java".to_owned()])
        );
        assert_eq!(resolve(2, 1), PathResolution::External("c".to_owned()));
    }

    #[test]
    fn type_usages_resolve_through_imports_and_packages() {
        let analyses = analyses();
        let resolver = JavaResolver::new(&analyses);
        let targets: Vec<(String, Option<String>)> = analyses[0]
            .type_usages
            .iter()
            .map(|usage| {
                (
                    usage.used_type[0].clone(),
                    resolver.resolve_type_usage(&analyses[0], usage),
                )
            })
            .collect();
        let target = |name: &str, path: Option<&str>| (name.to_owned(), path.map(str::to_owned));
        assert_eq!(
            targets,
            [
                target("B", Some("src/main/java/b/B.java")),
                target("C", Some("src/main/java/c/C.java")),
                target("Same", Some("src/main/java/a/Same.java")),
                target("List", None),
                target("D", Some("src/main/java/c/D.java")),
            ]
        );
    }
}
