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

use serde_json::Value;

use crate::cargo_config::PATCH_FILE;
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

/// The name a manifest gives its own package; none for a virtual manifest.
pub fn manifest_package_name(manifest: &str) -> Option<String> {
    let doc = manifest.parse::<toml_edit::DocumentMut>().ok()?;
    doc.get("package")?
        .get("name")?
        .as_str()
        .map(str::to_string)
}

/// The `declared` git packages `lock` carries a local-pins patch for: held
/// with no git source (the patch resolved them from a path), or listed as an
/// unused patch with no source (the patch reached a project that uses none of
/// them, and cargo recorded it). A declared package the lock does not hold
/// at all (not yet resolved) is no problem, nor is an unused patch from git.
pub fn patched_in_lock(declared: &BTreeSet<String>, lock: &str) -> Vec<String> {
    let Ok(doc) = lock.parse::<toml_edit::DocumentMut>() else {
        return Vec::new();
    };
    let entries = |table: Option<&toml_edit::Item>| {
        table
            .and_then(|t| t.as_array_of_tables())
            .into_iter()
            .flatten()
            .filter_map(|p| {
                let name = p.get("name")?.as_str()?.to_string();
                let source = p.get("source").and_then(|s| s.as_str()).map(str::to_string);
                Some((name, source))
            })
            .collect::<Vec<_>>()
    };
    let mut from_git = BTreeSet::new();
    let mut held = BTreeSet::new();
    for (name, source) in entries(doc.get("package")) {
        if source.is_some_and(|s| s.starts_with("git+")) {
            from_git.insert(name.clone());
        }
        held.insert(name);
    }
    let unused_paths: BTreeSet<String> = entries(doc.get("patch").and_then(|p| p.get("unused")))
        .into_iter()
        .filter(|(_, source)| source.is_none())
        .map(|(name, _)| name)
        .collect();
    declared
        .iter()
        .filter(|n| (held.contains(*n) && !from_git.contains(*n)) || unused_paths.contains(*n))
        .cloned()
        .collect()
}

fn run(mut cmd: std::process::Command, args: &[&str]) -> Option<String> {
    let out = cmd.args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    run(crate::git::git(dir), args)
}

/// [`git`] reading the index a git hook was handed (`GIT_INDEX_FILE`, a
/// temporary one for `git commit -a` or `git commit <paths>`): the index the
/// commit is made from, and the one `repin --stage` writes. Outside a hook,
/// the repository's own index.
fn git_index(dir: &Path, args: &[&str]) -> Option<String> {
    run(crate::git::git_staging(dir), args)
}

/// The tracked files named `name` in the index [`git_index`] reads,
/// relative to the repository's top.
fn tracked(top: &Path, name: &str) -> Vec<String> {
    git_index(top, &["ls-files", "-z", "--", name, &format!("**/{name}")])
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
        Place::Staged => git_index(top, &["show", &format!(":{rel}")]),
        Place::Head => git(top, &["show", &format!("HEAD:{rel}")]),
        Place::WorkTree => std::fs::read_to_string(top.join(rel)).ok(),
    }
}

/// How to put `rel` back, found carrying the patch at `place`. The lock of
/// the project the patch belongs to (beside its `.cargo/local-pins.toml`)
/// has `clear`; any other, a project nested in the tree, has git.
fn remedy(top: &Path, rel: &str, place: Place) -> String {
    let dir = Path::new(rel).parent().unwrap_or(Path::new(""));
    if top.join(dir).join(".cargo").join(PATCH_FILE).exists() {
        return format!("run `cargo local-pins clear` and stage {rel} again");
    }
    match place {
        Place::Head => format!(
            "restore it from a commit the patch had not reached: \
             `git restore --source=<commit> --staged --worktree -- {rel}`, and commit it"
        ),
        Place::Staged | Place::WorkTree => {
            format!("restore it: `git restore --source=HEAD --staged --worktree -- {rel}`")
        }
    }
}

/// Refuse when the repository holding `dir` has a Cargo.lock, at any of
/// `places`, that carries a local-pins patch for a git dependency its
/// manifests declare ([`patched_in_lock`]): its own lock, or that of a
/// project nested in its tree, which the patch reaches too. Outside a git
/// repository there is nothing to check.
pub fn check(dir: &Path, places: &[Place]) -> Result<(), Error> {
    let Some(top) = git(dir, &["rev-parse", "--show-toplevel"]) else {
        return Ok(());
    };
    let top = PathBuf::from(top.trim());
    let manifests: Vec<String> = tracked(&top, "Cargo.toml")
        .iter()
        .filter_map(|m| std::fs::read_to_string(top.join(m)).ok())
        .collect();
    // A path crate of this repo has no git source in the lock either way; it
    // is the repo's own, never a git dependency a patch resolved from a path.
    let own: BTreeSet<String> = manifests
        .iter()
        .filter_map(|m| manifest_package_name(m))
        .collect();
    let declared: BTreeSet<String> = manifests
        .iter()
        .flat_map(|m| manifest_git_names(m))
        .filter(|n| !own.contains(n))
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
                found.push(format!(
                    "{rel} {}: {} ({})",
                    place.describe(),
                    names.join(", "),
                    remedy(&top, &rel, place)
                ));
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
/// `&&`, `||`, `;`, `|`, `&` or newline separated part is read on its own, in
/// order, and a part that does not split as shell words is skipped.
///
/// The directory is carried across parts as the shell would: `cd` and
/// `pushd` move it (relative to the directory then current), `popd` returns
/// it, and a `( ... )` subshell, which includes `$( ... )`, restores it on
/// leaving. A bare `cd` goes to `$HOME` (no `$HOME`: stays). `cd -` goes to
/// the directory the command last left (none yet: stays). A target the shell
/// would expand (`$X`, a glob, `~user`) is unknowable here and leaves the
/// directory where the command last named it, so the check still reads a
/// real repository rather than none. `git -C` composes on top.
pub fn git_steps(command: &str, cwd: &Path) -> Vec<GitStep> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    git_steps_in(command, cwd, home.as_deref())
}

/// A shell command's pieces: the parts between separators, and the
/// parentheses that open and close a subshell.
#[derive(Debug, PartialEq, Eq)]
enum Token {
    Part(String),
    Open,
    Close,
}

/// Split `command` at `&&`, `||`, `;`, `|`, a lone `&` (not a redirect's, as
/// in `2>&1` or `&>`) and newline (blind to quotes, so a
/// separator inside quotes over-matches: that costs a check, never a missed
/// one) and at parentheses outside quotes.
fn tokens(command: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut part = String::new();
    let mut quote: Option<char> = None;
    let mut chars = command.chars().peekable();
    let flush = |part: &mut String, out: &mut Vec<Token>| {
        out.push(Token::Part(std::mem::take(part)));
    };
    while let Some(c) = chars.next() {
        match c {
            '&' | '|' if chars.peek() == Some(&c) => {
                chars.next();
                flush(&mut part, &mut out);
                quote = None;
            }
            '&' if quote.is_none() && !part.ends_with(['>', '<']) && chars.peek() != Some(&'>') => {
                flush(&mut part, &mut out);
            }
            ';' | '|' | '\n' => {
                flush(&mut part, &mut out);
                quote = None;
            }
            '(' | ')' if quote.is_none() => {
                flush(&mut part, &mut out);
                out.push(if c == '(' { Token::Open } else { Token::Close });
            }
            '\\' if quote != Some('\'') => {
                part.push(c);
                part.extend(chars.next());
            }
            '\'' | '"' => {
                if quote.is_none() {
                    quote = Some(c);
                } else if quote == Some(c) {
                    quote = None;
                }
                part.push(c);
            }
            _ => part.push(c),
        }
    }
    flush(&mut part, &mut out);
    out
}

/// The shell's working directory and the directories `popd` returns to.
#[derive(Clone)]
struct Cwd {
    dir: PathBuf,
    /// `$OLDPWD`: where `cd -` goes.
    prev: Option<PathBuf>,
    stack: Vec<PathBuf>,
}

impl Cwd {
    fn go(&mut self, to: PathBuf) {
        self.prev = Some(std::mem::replace(&mut self.dir, to));
    }

    /// Where `cd target` / `pushd target` leads, or `None` when the target
    /// cannot be known without running the shell.
    fn resolve(&self, target: Option<&str>, home: Option<&Path>) -> Option<PathBuf> {
        match target {
            None => home.map(Path::to_path_buf),
            Some("-") => self.prev.clone(),
            Some("~") => home.map(Path::to_path_buf),
            Some(t) if t.starts_with("~/") => home.map(|h| h.join(&t[2..])),
            Some(t) if t.starts_with('~') || t.contains(['$', '`', '*', '?', '[', '{']) => None,
            Some(t) => Some(self.dir.join(t)),
        }
    }
}

/// The first argument of `cd` / `pushd` that is not an option.
fn dir_arg(args: &[String]) -> Option<&str> {
    let mut args = args.iter().map(String::as_str);
    loop {
        match args.next()? {
            "--" => return args.next(),
            a if a.starts_with('-') && a.len() > 1 => {}
            a => return Some(a),
        }
    }
}

fn git_steps_in(command: &str, cwd: &Path, home: Option<&Path>) -> Vec<GitStep> {
    let mut at = Cwd {
        dir: cwd.to_path_buf(),
        prev: None,
        stack: Vec::new(),
    };
    let mut subshells: Vec<Cwd> = Vec::new();
    let mut steps = Vec::new();
    for token in tokens(command) {
        let part = match token {
            Token::Open => {
                subshells.push(at.clone());
                continue;
            }
            Token::Close => {
                if let Some(outer) = subshells.pop() {
                    at = outer;
                }
                continue;
            }
            Token::Part(part) => part,
        };
        let Ok(words) = shell_words::split(&part) else {
            continue;
        };
        let Some((i, program)) = command_word(&words) else {
            continue;
        };
        let args = &words[i + 1..];
        match program {
            "cd" => {
                if let Some(to) = at.resolve(dir_arg(args), home) {
                    at.go(to);
                }
            }
            "pushd" => {
                if let Some(to) = at.resolve(dir_arg(args), home) {
                    at.stack.push(at.dir.clone());
                    at.go(to);
                }
            }
            "popd" => {
                if let Some(to) = at.stack.pop() {
                    at.go(to);
                }
            }
            "git" => steps.extend(git_step(args, &at.dir)),
            _ => {}
        }
    }
    steps
}

/// Shell words that can lead a part without being its command: the part
/// after `then`, `do`, `{` or `!` is the command, and `if`, `while` and
/// `until` lead a condition that is one.
const LEADING_KEYWORDS: [&str; 12] = [
    "{", "}", "if", "then", "elif", "else", "fi", "do", "done", "while", "until", "!",
];

/// The index and program name of the command in `words`, past any leading
/// keywords and `NAME=value` assignments.
fn command_word(words: &[String]) -> Option<(usize, &str)> {
    let i = words.iter().position(|w| {
        !LEADING_KEYWORDS.contains(&w.as_str()) && (!w.contains('=') || w.starts_with('-'))
    })?;
    let program = Path::new(&words[i]).file_name()?.to_str()?;
    Some((i, program))
}

/// The step a `git` command is, given its `words` after `git`, run in `cwd`.
fn git_step(words: &[String], cwd: &Path) -> Option<GitStep> {
    let mut i = 0;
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
        steps_home(command, None)
    }

    fn steps_home(command: &str, home: Option<&str>) -> Vec<(String, Vec<Place>)> {
        git_steps_in(command, Path::new("/w"), home.map(Path::new))
            .into_iter()
            .map(|s| (s.dir.display().to_string(), s.places))
            .collect()
    }

    fn dirs_home(command: &str, home: &str) -> Vec<String> {
        steps_home(command, Some(home))
            .into_iter()
            .map(|(d, _)| d)
            .collect()
    }

    fn dirs(command: &str) -> Vec<String> {
        steps(command).into_iter().map(|(d, _)| d).collect()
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
    fn test_manifest_package_name_reads_the_package_table() {
        assert_eq!(
            manifest_package_name("[package]\nname = \"me\"\n"),
            Some("me".to_string())
        );
        assert_eq!(manifest_package_name("[workspace]\nmembers = []\n"), None);
        assert_eq!(manifest_package_name("[package"), None);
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

    // Found in illuminated-review: a fixture crate nested in the repository
    // was built under the patch it inherits from `.cargo/config.toml`, uses
    // none of the patched crates, and cargo recorded each one as an unused
    // path patch in the fixture's own lock.
    #[test]
    fn test_patched_in_lock_names_declared_packages_in_unused_patch_entries() {
        let lock = "version = 4\n\n\
            [[package]]\nname = \"fixture\"\nversion = \"0.1.0\"\n\n\
            [[patch.unused]]\nname = \"a\"\nversion = \"0.1.0\"\n";

        assert_eq!(
            patched_in_lock(&names(&["a", "b"]), lock),
            vec!["a".to_string()]
        );
    }

    // An unused patch with a git source is no local path, and one naming no
    // git dependency of the repository is the project's own committed patch.
    #[test]
    fn test_patched_in_lock_ignores_unused_patch_entries_with_a_git_source_or_undeclared() {
        let lock = "version = 4\n\n\
            [[patch.unused]]\nname = \"a\"\nversion = \"0.1.0\"\nsource = \"git+u?rev=1#1\"\n\n\
            [[patch.unused]]\nname = \"vendored\"\nversion = \"0.1.0\"\n";

        assert!(patched_in_lock(&names(&["a"]), lock).is_empty());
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
            steps("ls && FOO=1 /usr/bin/git -C sub -c k=v --no-pager commit; git push"),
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
    fn test_git_steps_judges_a_commit_in_the_directory_cd_moved_to() {
        assert_eq!(
            steps("cd /other/worktree && git commit -qam x"),
            [(
                "/other/worktree".into(),
                vec![Place::Staged, Place::WorkTree]
            )]
        );
    }

    #[test]
    fn test_git_steps_resolves_a_relative_cd_against_the_current_directory() {
        assert_eq!(dirs("cd a && cd b && git push"), ["/w/a/b"]);
        assert_eq!(dirs("cd a; cd /abs; cd c\ngit push"), ["/abs/c"]);
        assert_eq!(dirs("git push && cd a"), ["/w"]);
    }

    #[test]
    fn test_git_steps_composes_dash_c_on_top_of_cd() {
        assert_eq!(dirs("cd a && git -C b push"), ["/w/a/b"]);
        assert_eq!(dirs("cd a && git -C /abs push"), ["/abs"]);
    }

    #[test]
    fn test_git_steps_scopes_a_cd_in_a_subshell_to_the_subshell() {
        assert_eq!(
            steps("(cd a && git push) && git commit -m x"),
            [
                ("/w/a".into(), vec![Place::Head]),
                ("/w".into(), vec![Place::Staged]),
            ]
        );
        assert_eq!(
            dirs("(cd a; (cd b; git push); git push); git push"),
            ["/w/a/b", "/w/a", "/w"]
        );
        assert_eq!(dirs("x=$(cd a && pwd); git push"), ["/w"]);
    }

    #[test]
    fn test_git_steps_pushd_moves_and_popd_returns() {
        assert_eq!(
            dirs("pushd a && git push && popd && git push"),
            ["/w/a", "/w"]
        );
        assert_eq!(dirs("pushd a; pushd b; popd; git push"), ["/w/a"]);
        assert_eq!(dirs("popd; git push"), ["/w"]);
    }

    #[test]
    fn test_git_steps_bare_cd_goes_home_and_cd_dash_goes_back() {
        assert_eq!(dirs_home("cd && git push", "/home/u"), ["/home/u"]);
        assert_eq!(dirs_home("cd ~ && git push", "/home/u"), ["/home/u"]);
        assert_eq!(dirs_home("cd ~/x && git push", "/home/u"), ["/home/u/x"]);
        assert_eq!(dirs("cd a && cd - && git push"), ["/w"]);
        // No earlier directory is known: stay where the command started.
        assert_eq!(dirs("cd - && git push"), ["/w"]);
        // No HOME to go to: stay put.
        assert_eq!(dirs("cd && git push"), ["/w"]);
    }

    #[test]
    fn test_git_steps_cd_reads_options_quotes_and_unknowable_targets() {
        assert_eq!(dirs("cd -P a && git push"), ["/w/a"]);
        assert_eq!(dirs("cd -- a && git push"), ["/w/a"]);
        assert_eq!(dirs("cd \"my dir\" && git push"), ["/w/my dir"]);
        // A target the shell would expand is unknowable here: keep the
        // directory the command last named.
        assert_eq!(dirs("cd a && cd $X && git push"), ["/w/a"]);
    }

    #[test]
    fn test_git_steps_reads_a_commit_whose_message_holds_parentheses() {
        assert_eq!(
            steps("cd a && git commit -m \"fix (x) now\""),
            [("/w/a".into(), vec![Place::Staged])]
        );
    }

    #[test]
    fn test_git_steps_reads_past_a_brace_group() {
        assert_eq!(dirs("{ cd x; git commit -m m; }"), ["/w/x"]);
        assert_eq!(dirs("{ git push; } && git push"), ["/w", "/w"]);
    }

    #[test]
    fn test_git_steps_reads_past_if_then_elif_else_fi() {
        assert_eq!(
            steps("if cd x; then git commit -qam m; fi"),
            [("/w/x".into(), vec![Place::Staged, Place::WorkTree])]
        );
        assert_eq!(
            dirs("if false; then :; elif true; then git push; fi"),
            ["/w"]
        );
        assert_eq!(dirs("if false; then :; else cd a; git push; fi"), ["/w/a"]);
    }

    #[test]
    fn test_git_steps_reads_past_loops() {
        assert_eq!(dirs("while true; do cd a; git push; done"), ["/w/a"]);
        assert_eq!(dirs("until false; do git push; done"), ["/w"]);
        assert_eq!(dirs("for f in a; do git push; done"), ["/w"]);
    }

    #[test]
    fn test_git_steps_reads_past_negation_and_assignments() {
        assert_eq!(dirs("! git push"), ["/w"]);
        assert_eq!(dirs("if FOO=1 git push; then :; fi"), ["/w"]);
    }

    #[test]
    fn test_git_steps_treats_a_single_ampersand_as_a_separator() {
        assert_eq!(dirs("true & git push"), ["/w"]);
        assert_eq!(dirs("cd a & git push"), ["/w/a"]);
        assert_eq!(dirs("git push &"), ["/w"]);
    }

    #[test]
    fn test_git_steps_ampersand_in_a_redirect_is_not_a_separator() {
        assert_eq!(dirs("cd a 2>&1 && git push"), ["/w/a"]);
        assert_eq!(dirs("cd a &>/dev/null && git push"), ["/w/a"]);
        assert_eq!(dirs("git push >&2"), ["/w"]);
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
