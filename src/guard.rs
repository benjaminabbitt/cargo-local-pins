//! Keep a patched Cargo.lock out of commits and pushes.
//!
//! While a local-pins patch is active, cargo resolves each patched crate from
//! a path, and the lock loses that crate's git `source`. A lock in that state
//! must not be committed. [`check`] looks at the lock as staged, at HEAD, or
//! in the working tree; [`pre_tool`] applies it to the `git commit` and `git
//! push` in an agent's shell command, as a ctxloom pre-tool hook.
//!
//! Nothing here runs cargo: the manifests and locks are read from git and
//! the file system, so the guard works where no toolchain resolves (a hook
//! may run with a remapped HOME) and answers fast.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::error::Error;

/// Where a lock is read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Staged,
    Head,
    WorkTree,
}

impl Place {
    fn describe(self) -> &'static str {
        match self {
            Place::Staged => "staged",
            Place::Head => "at HEAD",
            Place::WorkTree => "in the working tree",
        }
    }
}

const DEP_TABLES: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];

/// The package names a manifest takes from git: every dependency table, the
/// workspace's and each target's included.
pub fn manifest_git_names(manifest: &str) -> BTreeSet<String> {
    let Ok(doc) = manifest.parse::<toml_edit::DocumentMut>() else {
        return BTreeSet::new();
    };
    let mut tables: Vec<&dyn toml_edit::TableLike> = Vec::new();
    for name in DEP_TABLES {
        if let Some(t) = doc.get(name).and_then(|t| t.as_table_like()) {
            tables.push(t);
        }
    }
    if let Some(t) = doc
        .get("workspace")
        .and_then(|w| w.get("dependencies"))
        .and_then(|t| t.as_table_like())
    {
        tables.push(t);
    }
    if let Some(targets) = doc.get("target").and_then(|t| t.as_table_like()) {
        for (_, target) in targets.iter() {
            for name in DEP_TABLES {
                if let Some(t) = target.get(name).and_then(|t| t.as_table_like()) {
                    tables.push(t);
                }
            }
        }
    }
    tables
        .into_iter()
        .flat_map(|t| t.iter())
        .filter_map(|(key, dep)| {
            let dep = dep.as_table_like()?;
            dep.get("git")?;
            Some(
                dep.get("package")
                    .and_then(|p| p.as_str())
                    .unwrap_or(key)
                    .to_string(),
            )
        })
        .collect()
}

/// The `declared` git packages `lock` holds with no git source: what a
/// local-pins patch leaves behind. A declared package the lock does not
/// hold at all (not yet resolved) is no problem.
pub fn patched_in_lock(declared: &BTreeSet<String>, lock: &str) -> Vec<String> {
    let Ok(doc) = lock.parse::<toml_edit::DocumentMut>() else {
        return Vec::new();
    };
    let mut from_git = BTreeSet::new();
    let mut held = BTreeSet::new();
    for p in doc
        .get("package")
        .and_then(|p| p.as_array_of_tables())
        .into_iter()
        .flatten()
    {
        let Some(name) = p.get("name").and_then(|n| n.as_str()) else {
            continue;
        };
        held.insert(name.to_string());
        if p.get("source")
            .and_then(|s| s.as_str())
            .is_some_and(|s| s.starts_with("git+"))
        {
            from_git.insert(name.to_string());
        }
    }
    declared
        .iter()
        .filter(|n| held.contains(*n) && !from_git.contains(*n))
        .cloned()
        .collect()
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The repository's tracked files named `name`, relative to its top.
fn tracked(top: &Path, name: &str) -> Vec<String> {
    git(top, &["ls-files", "-z", "--", name, &format!("**/{name}")])
        .map(|out| {
            out.split('\0')
                .filter(|f| !f.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn read_lock(top: &Path, rel: &str, place: Place) -> Option<String> {
    match place {
        Place::Staged => git(top, &["show", &format!(":{rel}")]),
        Place::Head => git(top, &["show", &format!("HEAD:{rel}")]),
        Place::WorkTree => std::fs::read_to_string(top.join(rel)).ok(),
    }
}

/// Refuse when the repository holding `dir` has a Cargo.lock, at any of
/// `places`, that resolves a git dependency its manifests declare from a
/// path. Outside a git repository there is nothing to check.
pub fn check(dir: &Path, places: &[Place]) -> Result<(), Error> {
    let Some(top) = git(dir, &["rev-parse", "--show-toplevel"]) else {
        return Ok(());
    };
    let top = PathBuf::from(top.trim());
    let declared: BTreeSet<String> = tracked(&top, "Cargo.toml")
        .iter()
        .filter_map(|m| std::fs::read_to_string(top.join(m)).ok())
        .flat_map(|m| manifest_git_names(&m))
        .collect();
    if declared.is_empty() {
        return Ok(());
    }
    let mut found = Vec::new();
    for rel in tracked(&top, "Cargo.lock") {
        for &place in places {
            let Some(lock) = read_lock(&top, &rel, place) else {
                continue;
            };
            let names = patched_in_lock(&declared, &lock);
            if !names.is_empty() {
                found.push(format!("{rel} {}: {}", place.describe(), names.join(", ")));
            }
        }
    }
    if found.is_empty() {
        Ok(())
    } else {
        Err(Error::PatchedLock {
            detail: found.join("; "),
        })
    }
}

// ---- the pre-tool hook -------------------------------------------------------

/// One `git commit` or `git push` in a shell command: the directory it runs
/// in and the locks it would take.
#[derive(Debug, PartialEq, Eq)]
pub struct GitStep {
    pub dir: PathBuf,
    pub places: Vec<Place>,
}

/// The `git commit` / `git push` steps of `command`, run from `cwd`. Each
/// `&&`, `||`, `;`, `|` or newline separated part is read on its own; a part
/// that does not split as shell words is skipped.
pub fn git_steps(command: &str, cwd: &Path) -> Vec<GitStep> {
    let mut parts = vec![command.to_string()];
    for sep in ["&&", "||", ";", "|", "\n"] {
        parts = parts
            .iter()
            .flat_map(|p| p.split(sep).map(str::to_string).collect::<Vec<_>>())
            .collect();
    }
    parts
        .iter()
        .filter_map(|p| shell_words::split(p).ok())
        .filter_map(|words| git_step(&words, cwd))
        .collect()
}

fn git_step(words: &[String], cwd: &Path) -> Option<GitStep> {
    let mut i = words
        .iter()
        .position(|w| !w.contains('=') || w.starts_with('-'))?;
    let program = Path::new(&words[i]).file_name()?.to_str()?;
    if program != "git" {
        return None;
    }
    i += 1;
    let mut dir = cwd.to_path_buf();
    while let Some(w) = words.get(i) {
        match w.as_str() {
            "-C" => {
                dir = dir.join(words.get(i + 1)?);
                i += 2;
            }
            "-c" | "--git-dir" | "--work-tree" | "--namespace" => i += 2,
            w if w.starts_with('-') => i += 1,
            _ => break,
        }
    }
    let (sub, args) = words.get(i..)?.split_first()?;
    let places = match sub.as_str() {
        "commit" if commits_all(args) => vec![Place::Staged, Place::WorkTree],
        "commit" => vec![Place::Staged],
        "push" => vec![Place::Head],
        _ => return None,
    };
    Some(GitStep { dir, places })
}

/// Whether `git commit` args stage every tracked change (`-a`, `--all`, or
/// `a` in a short-option cluster before an option that takes a value).
fn commits_all(args: &[String]) -> bool {
    args.iter().any(|a| {
        if a == "--all" {
            return true;
        }
        if a.starts_with("--") || !a.starts_with('-') {
            return false;
        }
        for c in a.chars().skip(1) {
            match c {
                'a' => return true,
                'm' | 'F' | 'c' | 'C' | 't' | 'S' | 'u' => return false,
                _ => {}
            }
        }
        false
    })
}

/// The hook's answer to a Claude Code PreToolUse `payload`: the reason to
/// deny, or `None` to allow. Anything it cannot read is allowed: a broken
/// guard never blocks the agent.
pub fn pre_tool(payload: &str, render: impl Fn(&Error) -> String) -> Option<String> {
    let v: Value = serde_json::from_str(payload).ok()?;
    let command = v["tool_input"]["command"].as_str()?;
    let cwd = v["cwd"]
        .as_str()
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())?;
    let reasons: Vec<String> = git_steps(command, &cwd)
        .into_iter()
        .filter_map(|step| match check(&step.dir, &step.places) {
            Err(e @ Error::PatchedLock { .. }) => Some(render(&e)),
            _ => None,
        })
        .collect();
    (!reasons.is_empty()).then(|| reasons.join("\n"))
}

/// The PreToolUse output that denies, with `reason`.
pub fn deny(reason: &str) -> String {
    serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        }
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn steps(command: &str) -> Vec<(String, Vec<Place>)> {
        git_steps(command, Path::new("/w"))
            .into_iter()
            .map(|s| (s.dir.display().to_string(), s.places))
            .collect()
    }

    #[test]
    fn test_manifest_git_names_reads_every_dependency_table() {
        let manifest = r#"
            [dependencies]
            a = { git = "u", rev = "1" }
            reg = "1"
            renamed = { git = "u", package = "real" }
            [dev-dependencies.b]
            git = "u"
            [build-dependencies]
            c = { git = "u" }
            [workspace.dependencies]
            d = { git = "u" }
            p = { path = "x" }
            [target.'cfg(unix)'.dependencies]
            e = { git = "u" }
        "#;

        assert_eq!(
            manifest_git_names(manifest),
            names(&["a", "b", "c", "d", "e", "real"])
        );
    }

    #[test]
    fn test_manifest_git_names_of_an_unparsable_manifest_is_empty() {
        assert!(manifest_git_names("[dependencies").is_empty());
    }

    #[test]
    fn test_patched_in_lock_names_declared_packages_without_a_git_source() {
        let lock = "version = 4\n\n\
            [[package]]\nname = \"a\"\nversion = \"0.1.0\"\n\n\
            [[package]]\nname = \"b\"\nversion = \"0.1.0\"\nsource = \"git+u?rev=1#1\"\n\n\
            [[package]]\nname = \"me\"\nversion = \"0.1.0\"\n";

        assert_eq!(
            patched_in_lock(&names(&["a", "b", "absent"]), lock),
            vec!["a".to_string()]
        );
    }

    #[test]
    fn test_patched_in_lock_of_an_unparsable_lock_is_empty() {
        assert!(patched_in_lock(&names(&["a"]), "[[package").is_empty());
    }

    #[test]
    fn test_git_steps_reads_commit_and_push() {
        assert_eq!(
            steps("git commit -m x"),
            [("/w".into(), vec![Place::Staged])]
        );
        assert_eq!(
            steps("git push origin main"),
            [("/w".into(), vec![Place::Head])]
        );
        assert!(steps("git status").is_empty());
        assert!(steps("cargo build").is_empty());
        assert!(steps("").is_empty());
    }

    #[test]
    fn test_git_steps_commit_all_also_takes_the_working_tree() {
        let both = vec![Place::Staged, Place::WorkTree];
        assert_eq!(steps("git commit -a -m x")[0].1, both);
        assert_eq!(steps("git commit --all")[0].1, both);
        assert_eq!(steps("git commit -am x")[0].1, both);
        assert_eq!(steps("git commit -ma")[0].1, vec![Place::Staged]);
        assert_eq!(steps("git commit --amend")[0].1, vec![Place::Staged]);
    }

    #[test]
    fn test_git_steps_follows_global_options_env_and_chains() {
        assert_eq!(
            steps("cd x && FOO=1 /usr/bin/git -C sub -c k=v --no-pager commit; git push"),
            [
                ("/w/sub".into(), vec![Place::Staged]),
                ("/w".into(), vec![Place::Head]),
            ]
        );
    }

    #[test]
    fn test_git_steps_reads_dash_c_first() {
        assert_eq!(
            steps("git -C a/b push"),
            [("/w/a/b".into(), vec![Place::Head])]
        );
    }

    #[test]
    fn test_git_steps_skips_a_part_that_does_not_split() {
        assert!(steps("git commit -m 'unterminated").is_empty());
        // Parts are split before quotes are read, so a separator inside
        // quotes over-matches; that costs a check, never a missed one.
        assert_eq!(steps("echo 'x && git push'").len(), 0);
        assert_eq!(steps("echo 'x && git push").len(), 1);
    }

    #[test]
    fn test_pre_tool_allows_what_it_cannot_read() {
        let render = |_: &Error| "r".to_string();
        assert_eq!(pre_tool("not json", render), None);
        assert_eq!(pre_tool(r#"{"tool_input":{}}"#, render), None);
        assert_eq!(
            pre_tool(r#"{"tool_input":{"command":"ls"},"cwd":"/"}"#, render),
            None
        );
    }

    #[test]
    fn test_place_says_where_the_lock_was_read() {
        assert_eq!(Place::Staged.describe(), "staged");
        assert_eq!(Place::Head.describe(), "at HEAD");
        assert_eq!(Place::WorkTree.describe(), "in the working tree");
    }

    #[test]
    fn test_deny_is_a_pre_tool_use_denial_with_the_reason() {
        let v: Value = serde_json::from_str(&deny("why")).unwrap();

        assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
        assert_eq!(v["hookSpecificOutput"]["permissionDecisionReason"], "why");
    }
}
