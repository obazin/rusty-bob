//! Resolving the URLs an HTML page references to files of the tree.
//!
//! A relative URL is looked up from the page's directory. A URL from the
//! site root (`/src/main.ts`) depends on where the site is served from,
//! which only the server knows: it is looked up from the page's directory,
//! then each enclosing one up to the tree root, nearest first. Development
//! servers also serve the `public/` (Vite) and `static/` (SvelteKit) folders
//! from the site root, so each directory is tried with them too. A URL from
//! the site root that matches no file leads nowhere without being an error:
//! the server may well answer it, as a route (`/`, `/report.php`) or from
//! elsewhere. A URL with a host is an external package named after the host.

use std::collections::HashSet;

use super::{PathResolution, join, normalize, parent_directory, relative_base};
use crate::analysis::{FileAnalysis, ImportPath};

/// Folders whose files a development server serves from the site root.
const STATIC_FOLDERS: [&str; 2] = ["public", "static"];

pub(super) struct HtmlResolver<'a> {
    known: &'a HashSet<&'a str>,
}

impl<'a> HtmlResolver<'a> {
    pub(super) fn new(known: &'a HashSet<&'a str>) -> Self {
        Self { known }
    }

    /// Resolves a reference recorded by the HTML analyser.
    pub(super) fn resolve(&self, page: &FileAnalysis, path: &ImportPath) -> PathResolution {
        if path.relative_level > 0 {
            return relative_base(&page.path, path.relative_level)
                .and_then(|base| self.find_served(base, &path.segments))
                .map_or(PathResolution::Unresolved, |file| {
                    PathResolution::Files(vec![file])
                });
        }
        match path.segments.split_first() {
            Some((first, rest)) if first.is_empty() => PathResolution::Files(
                self.find_from_site_root(&page.path, rest)
                    .into_iter()
                    .collect(),
            ),
            Some((host, _)) => PathResolution::External(host.clone()),
            None => PathResolution::Unresolved,
        }
    }

    fn find_from_site_root(&self, page: &str, segments: &[String]) -> Option<String> {
        let mut directory = parent_directory(page);
        loop {
            let found = self.find_served(directory, segments);
            if found.is_some() || directory.is_empty() {
                return found;
            }
            directory = parent_directory(directory);
        }
    }

    /// [`Self::find`] from `directory`, else from its static folders.
    fn find_served(&self, directory: &str, segments: &[String]) -> Option<String> {
        self.find(directory, segments).or_else(|| {
            STATIC_FOLDERS
                .iter()
                .find_map(|folder| self.find(&join(directory, [*folder]), segments))
        })
    }

    /// The file a URL path names from `directory`: as written, else as a
    /// page without its extension (`about` → `about.html`) or a directory
    /// (`docs/` → `docs/index.html`).
    fn find(&self, directory: &str, segments: &[String]) -> Option<String> {
        let target = normalize(&join(directory, segments.iter().map(String::as_str)))?;
        let directory_url = segments.last().is_none_or(String::is_empty);
        let candidates = if directory_url {
            vec![join(&target, ["index.html"])]
        } else {
            vec![
                target.clone(),
                format!("{target}.html"),
                join(&target, ["index.html"]),
            ]
        };
        candidates
            .into_iter()
            .find(|candidate| self.known.contains(candidate.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use crate::analysis::{FileAnalysis, Language};
    use crate::dependency::DependencyKind;
    use crate::language::analyze_file;
    use crate::resolution::{Resolution, ResolutionOptions, resolve_dependencies};

    fn resolve(files: &[(&str, &str)]) -> Resolution {
        let analyses: Vec<FileAnalysis> = files
            .iter()
            .filter_map(|(path, source_code)| {
                let language = Language::from_path(std::path::Path::new(path))?;
                Some(analyze_file(language, source_code.as_bytes(), path))
            })
            .collect();
        let known: Vec<String> = files.iter().map(|(path, _)| (*path).to_owned()).collect();
        resolve_dependencies(&analyses, &known, &ResolutionOptions::default())
    }

    fn targets(resolution: &Resolution) -> Vec<(&str, DependencyKind)> {
        resolution
            .dependencies
            .iter()
            .map(|dependency| (dependency.target.as_str(), dependency.kind))
            .collect()
    }

    #[test]
    fn relative_urls_are_looked_up_from_the_page() {
        let resolution = resolve(&[
            (
                "site/blog/post.html",
                r#"<link href="../css/site.css"><a href="../about">About</a><a href="../docs/">Docs</a><img src="pictures/cat.jpg"><a href="missing.html"></a>"#,
            ),
            ("site/css/site.css", ""),
            ("site/about.html", ""),
            ("site/docs/index.html", ""),
            ("site/blog/pictures/cat.jpg", ""),
        ]);
        assert_eq!(
            targets(&resolution),
            [
                ("site/css/site.css", DependencyKind::Reference),
                ("site/about.html", DependencyKind::Reference),
                ("site/docs/index.html", DependencyKind::Reference),
                ("site/blog/pictures/cat.jpg", DependencyKind::Reference),
            ]
        );
        let unresolved: Vec<&str> = resolution
            .unresolved_imports
            .iter()
            .map(|import| import.text.as_str())
            .collect();
        assert_eq!(unresolved, ["missing.html"]);
    }

    #[test]
    fn urls_from_the_site_root_are_looked_up_from_the_page_upwards() {
        // Shaped like Vite apps in a monorepo: Excalidraw serves `public/` of the root.
        let resolution = resolve(&[
            (
                "apps/web/index.html",
                r#"<script type="module" src="/src/main.ts"></script>
<link rel="icon" href="/favicon.svg"><link rel="apple-touch-icon" href="/apple-touch-icon.png">
<link rel="manifest" href="/manifest.json"><a href="/">Home</a><a href="/account/settings">Settings</a>
<img src="./logo.png">"#,
            ),
            ("apps/web/package.json", "{}"),
            ("apps/web/src/main.ts", ""),
            ("apps/web/public/favicon.svg", ""),
            ("apps/web/public/logo.png", ""),
            ("apps/web/static/manifest.json", ""),
            ("public/apple-touch-icon.png", ""),
            ("public/favicon.svg", ""),
        ]);
        assert_eq!(
            targets(&resolution),
            [
                ("apps/web/src/main.ts", DependencyKind::Reference),
                ("apps/web/public/favicon.svg", DependencyKind::Reference),
                ("public/apple-touch-icon.png", DependencyKind::Reference),
                ("apps/web/static/manifest.json", DependencyKind::Reference),
                ("apps/web/public/logo.png", DependencyKind::Reference),
            ]
        );
        // `/` and `/account/settings` may be routes of the server.
        assert!(resolution.unresolved_imports.is_empty());
    }

    #[test]
    fn urls_with_a_host_are_external_packages() {
        let resolution = resolve(&[(
            "index.html",
            r#"<script src="https://cdn.jsdelivr.net/npm/x.js"></script><link href="//fonts.googleapis.com/css"><script src="HTTP://Example.com/a.js"></script>"#,
        )]);
        let packages: Vec<&str> = resolution
            .external_imports
            .iter()
            .map(|import| import.package.as_str())
            .collect();
        assert_eq!(
            packages,
            ["cdn.jsdelivr.net", "fonts.googleapis.com", "Example.com"]
        );
    }

    #[test]
    fn inline_scripts_import_like_javascript_files() {
        let resolution = resolve(&[
            (
                "examples/index.html",
                "<script type=\"module\">\n  import { App } from './app';\n  import { createRoot } from 'react-dom/client';\n</script>",
            ),
            ("examples/app.tsx", "export const App = () => <main />;"),
        ]);
        assert_eq!(
            targets(&resolution),
            [("examples/app.tsx", DependencyKind::Import)]
        );
        assert_eq!(resolution.external_imports[0].package, "react-dom");
    }
}
