//! Rust crate names from `Cargo.toml`: code refers to a crate by its library
//! name, which need not match its directory.

use std::fmt;

use serde::Serialize;

use super::parent_directory;

/// A Cargo package of the tree and the name its library is imported by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CargoPackage {
    /// The directory holding `Cargo.toml`, relative to the tree root; `""` for the root.
    pub directory: String,
    /// `[lib] name`, else `[package] name` with `-` turned into `_`.
    pub crate_name: String,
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
    Ok(library_name.or(package_name).map(|name| CargoPackage {
        directory: parent_directory(path).to_owned(),
        crate_name: name.replace('-', "_"),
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
            })
        );
        assert_eq!(
            package("Cargo.toml", "[package]\nname = \"audio-stack-rs\"\n"),
            Some(CargoPackage {
                directory: String::new(),
                crate_name: "audio_stack_rs".to_owned(),
            })
        );
        assert_eq!(
            package("Cargo.toml", "[workspace]\nmembers = [\"a\"]\n"),
            None
        );
        assert!(parse_cargo_manifest("Cargo.toml", "[package\n").is_err());
    }
}
