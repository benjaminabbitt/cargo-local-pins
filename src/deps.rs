//! The git-sourced packages in a project's resolved dependency graph, read
//! from `cargo metadata --format-version 1` output.

use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;

use crate::errmsg;
use crate::gitremote::canonical;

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
        .filter_map(|p| git_dep(p["name"].as_str()?, p["source"].as_str()?))
        .collect();
    Ok(deps.into_iter().collect())
}

/// The git packages a project's manifests declare, from `cargo metadata
/// --no-deps --format-version 1` (which resolves nothing, so a pin that
/// exists only locally is no obstacle): every workspace member's
/// dependencies whose `source` is git, by package name, deduped and sorted.
pub fn declared_git_deps(no_deps_metadata_json: &str) -> Result<Vec<GitDep>, DepsError> {
    let meta: serde_json::Value = serde_json::from_str(no_deps_metadata_json)
        .map_err(|e| DepsError::BadMetadata(e.to_string()))?;
    let packages = meta["packages"]
        .as_array()
        .ok_or_else(|| DepsError::BadMetadata("no packages array".into()))?;
    let deps: BTreeSet<GitDep> = packages
        .iter()
        .flat_map(|p| p["dependencies"].as_array().into_iter().flatten())
        .filter_map(|d| git_dep(d["name"].as_str()?, d["source"].as_str()?))
        .collect();
    Ok(deps.into_iter().collect())
}

/// A package `name` from `source`, when the source is git.
fn git_dep(name: &str, source: &str) -> Option<GitDep> {
    let url = source.strip_prefix("git+")?.split(['?', '#']).next()?;
    Some(GitDep {
        name: name.to_string(),
        url: url.to_string(),
    })
}

/// The git packages a `Cargo.lock` holds, direct and transitive: each
/// `[[package]]` whose `source` is git, deduped and sorted. Text that does
/// not parse as a lock is an error.
pub fn locked_git_deps(lock: &str) -> Result<Vec<GitDep>, DepsError> {
    let doc: toml_edit::DocumentMut = lock
        .parse()
        .map_err(|e: toml_edit::TomlError| DepsError::BadMetadata(e.to_string()))?;
    let deps: BTreeSet<GitDep> = doc
        .get("package")
        .and_then(|p| p.as_array_of_tables())
        .into_iter()
        .flatten()
        .filter_map(|p| git_dep(p.get("name")?.as_str()?, p.get("source")?.as_str()?))
        .collect();
    Ok(deps.into_iter().collect())
}

/// The locked version of each git-sourced package in a `Cargo.lock`, by
/// name. A lock that does not parse has none.
pub fn locked_git_versions(lock: &str) -> BTreeMap<String, String> {
    let Ok(doc) = lock.parse::<toml_edit::DocumentMut>() else {
        return BTreeMap::new();
    };
    doc.get("package")
        .and_then(|p| p.as_array_of_tables())
        .into_iter()
        .flatten()
        .filter(|p| {
            p.get("source")
                .and_then(|s| s.as_str())
                .is_some_and(|s| s.starts_with("git+"))
        })
        .filter_map(|p| {
            Some((
                p.get("name")?.as_str()?.to_string(),
                p.get("version")?.as_str()?.to_string(),
            ))
        })
        .collect()
}

/// The `cargo update -p` specs that name `package` in `lock`: the bare name
/// when the lock holds it once, else the full package id of each git entry
/// pinned at one of `old_revs` (`git+URL?rev=REV#name@version`, as cargo's
/// own ambiguity help spells it). A bare name is cargo-ambiguous once the
/// lock holds the package at two revs. With several entries and none at an
/// old rev, the bare name is returned and cargo's refusal stands.
pub fn lock_specs(lock: &str, package: &str, old_revs: &BTreeSet<String>) -> Vec<String> {
    let bare = vec![package.to_string()];
    let Ok(doc) = lock.parse::<toml_edit::DocumentMut>() else {
        return bare;
    };
    let entries: Vec<LockedPackage> = doc
        .get("package")
        .and_then(|p| p.as_array_of_tables())
        .into_iter()
        .flatten()
        .filter_map(LockedPackage::read)
        .filter(|p| p.name == package)
        .collect();
    if entries.len() < 2 {
        return bare;
    }
    let specs: Vec<String> = entries
        .iter()
        .filter_map(|p| {
            let source = p.source.as_deref()?.strip_prefix("git+")?;
            let (url_rev, sha) = source.split_once('#')?;
            let pinned = url_rev.split_once("?rev=").map(|(_, r)| r);
            let old = old_revs
                .iter()
                .any(|o| !o.is_empty() && (pinned == Some(o) || sha.starts_with(o.as_str())));
            old.then(|| format!("git+{url_rev}#{}@{}", p.name, p.version))
        })
        .collect();
    if specs.is_empty() { bare } else { specs }
}

/// A repository a `Cargo.lock` holds at more than one rev.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Split {
    /// The repository's canonical key.
    pub repo: String,
    /// Every distinct rev of it in the lock, sorted.
    pub revs: Vec<String>,
    /// The packages that depend on a rev other than the repository's new
    /// one, as `name version` and, for a git package, `(repository)`, sorted.
    pub holders: Vec<String>,
}

/// The repositories among `moved` (canonical key to the rev repin moved it
/// to) that `lock` holds at more than one rev. A lock that does not parse
/// holds none.
pub fn lock_splits(lock: &str, moved: &BTreeMap<String, String>) -> Vec<Split> {
    let Ok(doc) = lock.parse::<toml_edit::DocumentMut>() else {
        return Vec::new();
    };
    let packages: Vec<LockedPackage> = doc
        .get("package")
        .and_then(|p| p.as_array_of_tables())
        .into_iter()
        .flatten()
        .filter_map(LockedPackage::read)
        .collect();
    let mut revs: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for p in &packages {
        if let Some((key, rev)) = p.git_rev()
            && let Some((key, _)) = moved.get_key_value(&key)
        {
            revs.entry(key).or_default().insert(rev);
        }
    }
    revs.into_iter()
        .filter(|(_, seen)| seen.len() > 1)
        .map(|(key, seen)| {
            let new = moved[key].as_str();
            let is_stale =
                |p: &LockedPackage| p.git_rev().is_some_and(|(k, rev)| k == key && rev != new);
            let stale: Vec<&LockedPackage> = packages.iter().filter(|p| is_stale(p)).collect();
            let holders: BTreeSet<String> = packages
                .iter()
                .filter(|p| !is_stale(p))
                .filter(|p| {
                    p.dependencies
                        .iter()
                        .any(|d| stale.iter().any(|s| s.is_named_by(d)))
                })
                .map(|p| match p.git_rev() {
                    Some((repo, _)) => format!(
                        "{} {} ({})",
                        p.name,
                        p.version,
                        repo.rsplit('/').next().unwrap_or(&repo)
                    ),
                    None => format!("{} {}", p.name, p.version),
                })
                .collect();
            Split {
                repo: key.to_string(),
                revs: seen.into_iter().map(str::to_string).collect(),
                holders: holders.into_iter().collect(),
            }
        })
        .collect()
}

/// The splits `after` holds among `moved` that `before` did not: a
/// repository the lock already held at two revs is not made worse by a move.
pub fn lock_new_splits(before: &str, after: &str, moved: &BTreeMap<String, String>) -> Vec<Split> {
    let already: BTreeSet<String> = lock_splits(before, moved)
        .into_iter()
        .map(|s| s.repo)
        .collect();
    lock_splits(after, moved)
        .into_iter()
        .filter(|s| !already.contains(&s.repo))
        .collect()
}

/// A lock source without its `#<resolved rev>`: how a dependency entry
/// spells the package it names.
fn without_fragment(source: &str) -> &str {
    source.split('#').next().unwrap_or(source)
}

/// One `[[package]]` of a lock.
struct LockedPackage {
    name: String,
    version: String,
    source: Option<String>,
    dependencies: Vec<String>,
}

impl LockedPackage {
    fn read(table: &toml_edit::Table) -> Option<Self> {
        Some(Self {
            name: table.get("name")?.as_str()?.to_string(),
            version: table.get("version")?.as_str()?.to_string(),
            source: table
                .get("source")
                .and_then(|s| s.as_str())
                .map(String::from),
            dependencies: table
                .get("dependencies")
                .and_then(|d| d.as_array())
                .into_iter()
                .flatten()
                .filter_map(|d| d.as_str().map(String::from))
                .collect(),
        })
    }

    /// The canonical repository key and the locked rev, for a git source.
    fn git_rev(&self) -> Option<(String, &str)> {
        let source = self.source.as_deref()?.strip_prefix("git+")?;
        let (url, rev) = source.split_once('#')?;
        Some((canonical(url)?, rev))
    }

    /// Whether a lock dependency entry (`name`, `name version` or
    /// `name version (source)`) is this package.
    fn is_named_by(&self, entry: &str) -> bool {
        let mut parts = entry.splitn(3, ' ');
        let name = parts.next().unwrap_or_default();
        let version = parts.next();
        let source = parts
            .next()
            .map(|s| s.trim_start_matches('(').trim_end_matches(')'));
        name == self.name
            && version.is_none_or(|v| v == self.version)
            && source.is_none_or(|s| Some(s) == self.source.as_deref().map(without_fragment))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lock_specs_names_the_old_rev_entry_in_full_when_the_lock_holds_two() {
        let lock = "[[package]]\nname = \"dep\"\nversion = \"0.1.0\"\nsource = \"git+https://h/r?rev=aaa111#aaa111ffff\"\n\n\
                    [[package]]\nname = \"dep\"\nversion = \"0.1.0\"\nsource = \"git+https://h/r?rev=bbb222#bbb222ffff\"\n";
        let old: BTreeSet<String> = ["aaa111".to_string()].into();
        assert_eq!(
            lock_specs(lock, "dep", &old),
            ["git+https://h/r?rev=aaa111#dep@0.1.0"]
        );
        assert_eq!(lock_specs(lock, "dep", &BTreeSet::new()), ["dep"]);
        assert_eq!(lock_specs(lock, "other", &old), ["other"]);
    }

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

    fn no_deps(deps: &[(&str, Option<&str>)]) -> String {
        let deps: Vec<_> = deps
            .iter()
            .map(|(name, src)| serde_json::json!({ "name": name, "source": src, "rename": null }))
            .collect();
        serde_json::json!({ "packages": [{ "name": "member", "source": null, "dependencies": deps }] })
            .to_string()
    }

    #[test]
    fn test_declared_git_deps_reads_members_dependencies() {
        let json = no_deps(&[
            ("foo", Some("git+https://github.com/o/foo?rev=abc")),
            (
                "serde",
                Some("registry+https://github.com/rust-lang/crates.io-index"),
            ),
            ("local", None),
        ]);

        assert_eq!(
            declared_git_deps(&json).unwrap(),
            vec![dep("foo", "https://github.com/o/foo")]
        );
    }

    #[test]
    fn test_declared_git_deps_across_members_dedupes() {
        let d =
            serde_json::json!({ "name": "foo", "source": "git+https://github.com/o/foo?rev=1" });
        let json = serde_json::json!({ "packages": [
            { "name": "a", "source": null, "dependencies": [d.clone()] },
            { "name": "b", "source": null, "dependencies": [d] },
        ] })
        .to_string();

        assert_eq!(declared_git_deps(&json).unwrap().len(), 1);
    }

    #[test]
    fn test_declared_git_deps_malformed_json_is_an_error() {
        assert!(matches!(
            declared_git_deps("["),
            Err(DepsError::BadMetadata(_))
        ));
    }

    #[test]
    fn test_locked_git_deps_reads_git_packages_transitive_included() {
        let lock = "version = 4\n\n\
            [[package]]\nname = \"consumer\"\nversion = \"0.1.0\"\n\n\
            [[package]]\nname = \"foo\"\nversion = \"0.1.0\"\n\
            source = \"git+https://github.com/o/foo?rev=abc#abc123\"\n\n\
            [[package]]\nname = \"bar\"\nversion = \"0.1.0\"\n\
            source = \"git+https://github.com/o/bar#def456\"\n\n\
            [[package]]\nname = \"serde\"\nversion = \"1.0.0\"\n\
            source = \"registry+https://github.com/rust-lang/crates.io-index\"\n";

        assert_eq!(
            locked_git_deps(lock).unwrap(),
            vec![
                dep("bar", "https://github.com/o/bar"),
                dep("foo", "https://github.com/o/foo")
            ]
        );
    }

    #[test]
    fn test_locked_git_deps_bad_lock_is_an_error() {
        assert!(matches!(
            locked_git_deps("[[package]\n"),
            Err(DepsError::BadMetadata(_))
        ));
    }

    #[test]
    fn test_git_deps_malformed_json_is_an_error() {
        assert!(matches!(git_deps("{"), Err(DepsError::BadMetadata(_))));
    }

    #[test]
    fn test_locked_git_versions_names_only_git_sources() {
        let lock = "version = 4\n\n\
            [[package]]\nname = \"a\"\nversion = \"0.1.2\"\nsource = \"git+https://h/r?rev=1#1\"\n\n\
            [[package]]\nname = \"b\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n\
            [[package]]\nname = \"c\"\nversion = \"0.3.0\"\n";

        let got = locked_git_versions(lock);

        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got["a"], "0.1.2");
    }

    #[test]
    fn test_locked_git_versions_of_an_unparsable_lock_is_empty() {
        assert!(locked_git_versions("[[package").is_empty());
    }

    // ---- a repository at more than one rev in a lock ---------------------------

    const OLD: &str = "1111111111111111111111111111111111111111";
    const NEW: &str = "2222222222222222222222222222222222222222";

    fn lock_header() -> &'static str {
        "# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\nversion = 4\n\n"
    }

    /// A consumer pinning `lib` at NEW and `mid`, which pins `lib` at OLD:
    /// the lock holds `lib` twice.
    fn split_lock() -> String {
        format!(
            "{}[[package]]\nname = \"consumer\"\nversion = \"0.1.0\"\ndependencies = [\n \"lib 0.1.0 (git+https://github.com/o/lib?rev={NEW})\",\n \"mid\",\n]\n\n\
             [[package]]\nname = \"lib\"\nversion = \"0.1.0\"\nsource = \"git+https://github.com/o/lib?rev={NEW}#{NEW}\"\n\n\
             [[package]]\nname = \"lib\"\nversion = \"0.1.0\"\nsource = \"git+https://github.com/o/lib?rev={OLD}#{OLD}\"\n\n\
             [[package]]\nname = \"mid\"\nversion = \"0.2.0\"\nsource = \"git+https://github.com/o/mid?rev=abc#abc0000000000000000000000000000000000000\"\ndependencies = [\n \"lib 0.1.0 (git+https://github.com/o/lib?rev={OLD})\",\n]\n",
            lock_header()
        )
    }

    fn clean_lock() -> String {
        format!(
            "{}[[package]]\nname = \"consumer\"\nversion = \"0.1.0\"\ndependencies = [\n \"lib\",\n \"mid\",\n]\n\n\
             [[package]]\nname = \"lib\"\nversion = \"0.1.0\"\nsource = \"git+https://github.com/o/lib?rev={NEW}#{NEW}\"\n\n\
             [[package]]\nname = \"mid\"\nversion = \"0.2.0\"\nsource = \"git+https://github.com/o/mid?rev=abc#abc0000000000000000000000000000000000000\"\ndependencies = [\n \"lib\",\n]\n",
            lock_header()
        )
    }

    fn moved(url: &str, rev: &str) -> BTreeMap<String, String> {
        BTreeMap::from([(crate::gitremote::canonical(url).unwrap(), rev.to_string())])
    }

    #[test]
    fn test_lock_splits_names_a_repo_at_two_revs_and_who_holds_the_old_one() {
        let got = lock_splits(&split_lock(), &moved("https://github.com/o/lib", NEW));

        assert_eq!(
            got,
            vec![Split {
                repo: "github.com/o/lib".into(),
                revs: vec![OLD.into(), NEW.into()],
                holders: vec!["mid 0.2.0 (mid)".into()],
            }]
        );
    }

    #[test]
    fn test_new_splits_skips_a_repo_the_lock_already_held_twice_before() {
        let moved = moved("https://github.com/o/lib", NEW);

        let got = lock_new_splits(&split_lock(), &split_lock(), &moved);
        assert!(got.is_empty(), "{got:?}");

        let got = lock_new_splits(&clean_lock(), &split_lock(), &moved);
        assert_eq!(got.len(), 1, "{got:?}");
    }

    #[test]
    fn test_lock_splits_a_repo_at_one_rev_is_clean() {
        let got = lock_splits(&clean_lock(), &moved("https://github.com/o/lib", NEW));

        assert!(got.is_empty(), "{got:?}");
    }

    #[test]
    fn test_lock_splits_ignores_a_split_in_a_repo_that_was_not_moved() {
        let got = lock_splits(&split_lock(), &moved("https://github.com/o/mid", "abc"));

        assert!(got.is_empty(), "{got:?}");
    }

    #[test]
    fn test_lock_splits_matches_the_url_however_the_lock_spells_it() {
        let got = lock_splits(&split_lock(), &moved("https://github.com/O/lib.git", NEW));

        assert_eq!(got.len(), 1, "{got:?}");
    }

    #[test]
    fn test_lock_splits_of_an_unparsable_lock_is_empty() {
        assert!(lock_splits("[[package", &moved("https://github.com/o/lib", NEW)).is_empty());
    }
}
