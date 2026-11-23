//! The git-sourced packages in a project's resolved dependency graph, read
//! from `cargo metadata --format-version 1` output.

use std::collections::BTreeSet;

use thiserror::Error;

use crate::errmsg;

/// A package Cargo takes from a git source.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct GitDep {
    pub name: String,
    /// The source URL as the project spells it, without the `git+` prefix,
    /// query or fragment. This is the `[patch."<url>"]` key.
    pub url: String,
}

#[derive(Debug, Error)]
pub enum DepsError {
    #[error("{msg}: {0}", msg = errmsg::BAD_METADATA)]
    BadMetadata(String),
}

/// Every distinct (name, url) git package in the graph, transitive ones
/// included, sorted. Workspace members and registry or path packages are
/// left out.
pub fn git_deps(metadata_json: &str) -> Result<Vec<GitDep>, DepsError> {
    let meta: serde_json::Value =
        serde_json::from_str(metadata_json).map_err(|e| DepsError::BadMetadata(e.to_string()))?;
    let packages = meta["packages"]
        .as_array()
        .ok_or_else(|| DepsError::BadMetadata("no packages array".into()))?;
    let deps: BTreeSet<GitDep> = packages
        .iter()
        .filter_map(|p| {
            let source = p["source"].as_str()?.strip_prefix("git+")?;
            let url = source.split(['?', '#']).next()?;
            Some(GitDep {
                name: p["name"].as_str()?.to_string(),
                url: url.to_string(),
            })
        })
        .collect();
    Ok(deps.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metadata(sources: &[(&str, Option<&str>)]) -> String {
        let packages: Vec<_> = sources
            .iter()
            .map(|(name, src)| serde_json::json!({ "name": name, "version": "0.1.0", "source": src }))
            .collect();
        serde_json::json!({ "packages": packages, "workspace_members": [] }).to_string()
    }

    fn dep(name: &str, url: &str) -> GitDep {
        GitDep {
            name: name.into(),
            url: url.into(),
        }
    }

    #[test]
    fn test_git_deps_reads_git_source_without_prefix_query_or_fragment() {
        let json = metadata(&[("foo", Some("git+https://github.com/o/foo?rev=abc#abc0123"))]);

        assert_eq!(
            git_deps(&json).unwrap(),
            vec![dep("foo", "https://github.com/o/foo")]
        );
    }

    #[test]
    fn test_git_deps_keeps_the_projects_spelling() {
        let json = metadata(&[(
            "foo",
            Some("git+https://github.com/O/foo.git?branch=main#abc"),
        )]);

        assert_eq!(
            git_deps(&json).unwrap()[0].url,
            "https://github.com/O/foo.git"
        );
    }

    #[test]
    fn test_git_deps_ignores_registry_and_path_packages() {
        let json = metadata(&[
            (
                "serde",
                Some("registry+https://github.com/rust-lang/crates.io-index"),
            ),
            ("local", None),
            ("foo", Some("git+https://github.com/o/foo#abc")),
        ]);

        assert_eq!(
            git_deps(&json).unwrap(),
            vec![dep("foo", "https://github.com/o/foo")]
        );
    }

    #[test]
    fn test_git_deps_lists_each_crate_of_a_multi_crate_repo() {
        let json = metadata(&[
            ("b", Some("git+https://github.com/o/ws?rev=1#1")),
            ("a", Some("git+https://github.com/o/ws?rev=1#1")),
        ]);

        assert_eq!(
            git_deps(&json).unwrap(),
            vec![
                dep("a", "https://github.com/o/ws"),
                dep("b", "https://github.com/o/ws")
            ]
        );
    }

    #[test]
    fn test_git_deps_dedupes_same_name_and_url() {
        let json = metadata(&[
            ("foo", Some("git+https://github.com/o/foo?rev=1#1")),
            ("foo", Some("git+https://github.com/o/foo?rev=2#2")),
        ]);

        assert_eq!(git_deps(&json).unwrap().len(), 1);
    }

    #[test]
    fn test_git_deps_malformed_json_is_an_error() {
        assert!(matches!(git_deps("{"), Err(DepsError::BadMetadata(_))));
    }
}
