//! Rust crate names from `Cargo.toml`: code refers to a crate by its library
//! name, which need not match its directory.

use std::fmt;

use serde::Serialize;

use super::{join, normalize, parent_directory};

/// A Cargo package of the tree and the name its library is imported by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CargoPackage {
    /// The directory holding `Cargo.toml`, relative to the tree root; `""` for the root.
    pub directory: String,
    /// `[lib] name`, else `[package] name` with `-` turned into `_`.
    pub crate_name: String,
    /// `[lib] path`, relative to the tree root, when the manifest sets one.
    pub library_root: Option<String>,
    /// Other files compiled as crates of their own, relative to the tree
    /// root: the build script (`build.rs` unless `package.build` says
    /// otherwise) and the `path` of `[[bin]]`, `[[example]]`, `[[test]]` and
    /// `[[bench]]` targets. They may not exist.
    pub crate_roots: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CargoManifestError {
    message: String,
}

impl fmt::Display for CargoManifestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for CargoManifestError {}

/// Parses the `Cargo.toml` at `path` (relative to the tree root). A virtual
/// workspace manifest, without `[package]`, gives `None`.
pub fn parse_cargo_manifest(
    path: &str,
    text: &str,
) -> Result<Option<CargoPackage>, CargoManifestError> {
    let manifest: toml::Table =
        text.parse()
            .map_err(|error: toml::de::Error| CargoManifestError {
                message: error.to_string(),
            })?;
    let library_name = manifest
        .get("lib")
        .and_then(|library| library.get("name"))
        .and_then(toml::Value::as_str);
    let package_name = manifest
        .get("package")
        .and_then(|package| package.get("name"))
        .and_then(toml::Value::as_str);
    let directory = parent_directory(path);
    let in_package = |relative: &str| normalize(&join(directory, [relative]));
    let library_root = manifest
        .get("lib")
        .and_then(|library| library.get("path"))
        .and_then(toml::Value::as_str)
        .and_then(in_package);
    let build_script = match manifest
        .get("package")
        .and_then(|package| package.get("build"))
    {
        None | Some(toml::Value::Boolean(true)) => Some("build.rs"),
        Some(toml::Value::String(script)) => Some(script.as_str()),
        Some(_) => None,
    };
    let target_paths = ["bin", "example", "test", "bench"]
        .into_iter()
        .filter_map(|section| manifest.get(section).and_then(toml::Value::as_array))
        .flatten()
        .filter_map(|target| target.get("path").and_then(toml::Value::as_str));
    let crate_roots = build_script
        .into_iter()
        .chain(target_paths)
        .filter_map(in_package)
        .collect();
    Ok(library_name.or(package_name).map(|name| CargoPackage {
        directory: directory.to_owned(),
        crate_name: name.replace('-', "_"),
        library_root,
        crate_roots,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_names_come_from_the_manifest() {
        let package =
            |path: &str, text: &str| parse_cargo_manifest(path, text).expect("valid TOML");
        assert_eq!(
            package(
                "millennium-rs/Cargo.toml",
                "[package]\nname = \"millennium\"\nversion = \"0.1.0\"\n"
            ),
            Some(CargoPackage {
                directory: "millennium-rs".to_owned(),
                crate_name: "millennium".to_owned(),
                library_root: None,
                crate_roots: vec!["millennium-rs/build.rs".to_owned()],
            })
        );
        assert_eq!(
            package(
                "Cargo.toml",
                "[package]\nname = \"audio-stack-rs\"\n[lib]\nname = \"audio\"\n"
            ),
            Some(CargoPackage {
                directory: String::new(),
                crate_name: "audio".to_owned(),
                library_root: None,
                crate_roots: vec!["build.rs".to_owned()],
            })
        );
        assert_eq!(
            package("Cargo.toml", "[package]\nname = \"audio-stack-rs\"\n"),
            Some(CargoPackage {
                directory: String::new(),
                crate_name: "audio_stack_rs".to_owned(),
                library_root: None,
                crate_roots: vec!["build.rs".to_owned()],
            })
        );
        assert_eq!(
            package("Cargo.toml", "[workspace]\nmembers = [\"a\"]\n"),
            None
        );
        assert!(parse_cargo_manifest("Cargo.toml", "[package\n").is_err());
    }

    #[test]
    fn explicit_targets_and_build_scripts_are_crate_roots() {
        let package = |text: &str| {
            parse_cargo_manifest("tools/kit/Cargo.toml", text)
                .expect("valid TOML")
                .expect("a package")
        };
        let package_with_targets = package(
            "bin = [\n  { name = \"intro1\", path = \"exercises/intro1.rs\" },\n]\n[package]\nname = \"kit\"\nbuild = \"scripts/build.rs\"\n[lib]\npath = \"./core/lib.rs\"\n[[example]]\nname = \"demo\"\npath = \"demos/demo.rs\"\n[[test]]\nname = \"named\"\n",
        );
        assert_eq!(
            package_with_targets.library_root.as_deref(),
            Some("tools/kit/core/lib.rs")
        );
        assert_eq!(
            package_with_targets.crate_roots,
            [
                "tools/kit/scripts/build.rs",
                "tools/kit/exercises/intro1.rs",
                "tools/kit/demos/demo.rs"
            ]
        );
        let without_build = package("[package]\nname = \"kit\"\nbuild = false\n");
        assert!(without_build.crate_roots.is_empty());
    }
}
