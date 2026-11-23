//! Fixtures: real git repositories and Cargo projects in temp directories.

#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// `git init` at `dir` (created) with the given remotes.
pub fn repo(dir: &Path, remotes: &[(&str, &str)]) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    for (name, url) in remotes {
        git(dir, &["remote", "add", name, url]);
    }
    dir.to_path_buf()
}

/// A library crate named `name` at `dir`.
pub fn lib_crate(dir: &Path, name: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n"),
    )
    .unwrap();
    fs::write(dir.join("src/lib.rs"), "pub fn hello() {}\n").unwrap();
}

/// A committed upstream repo holding crate `name`; returns (dir, file URL, head rev).
pub fn upstream(dir: &Path, name: &str) -> (PathBuf, String, String) {
    repo(dir, &[]);
    lib_crate(dir, name);
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "init"]);
    let rev = git(dir, &["rev-parse", "HEAD"]);
    let url = format!("file://{}", dir.display());
    (dir.to_path_buf(), url, rev)
}

/// A clone of `url` at `dir`, whose `origin` is `url`.
pub fn clone(url: &str, dir: &Path) -> PathBuf {
    fs::create_dir_all(dir.parent().unwrap()).unwrap();
    git(
        dir.parent().unwrap(),
        &["clone", "-q", url, dir.to_str().unwrap()],
    );
    dir.to_path_buf()
}

/// A binary crate `consumer` at `dir` depending on `dep` by git `url` + `rev`.
pub fn consumer(dir: &Path, dep: &str, url: &str, rev: &str) -> PathBuf {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        format!(
            "[package]\nname = \"consumer\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
             [dependencies]\n{dep} = {{ git = \"{url}\", rev = \"{rev}\" }}\n"
        ),
    )
    .unwrap();
    fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
    repo(dir, &[]);
    dir.to_path_buf()
}

/// A committed upstream repo whose root is a workspace holding one member
/// crate per name; returns (file URL, head rev).
pub fn upstream_ws(dir: &Path, crates: &[&str]) -> (String, String) {
    repo(dir, &[]);
    let members: Vec<String> = crates.iter().map(|c| format!("\"{c}\"")).collect();
    fs::write(
        dir.join("Cargo.toml"),
        format!(
            "[workspace]\nmembers = [{}]\nresolver = \"2\"\n",
            members.join(", ")
        ),
    )
    .unwrap();
    for c in crates {
        lib_crate(&dir.join(c), c);
    }
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "init"]);
    let rev = git(dir, &["rev-parse", "HEAD"]);
    (format!("file://{}", dir.display()), rev)
}

/// A binary crate `consumer` at `dir` depending on each (crate, url, rev).
pub fn consumer_of(dir: &Path, deps: &[(&str, &str, &str)]) -> PathBuf {
    fs::create_dir_all(dir.join("src")).unwrap();
    let lines: Vec<String> = deps
        .iter()
        .map(|(name, url, rev)| format!("{name} = {{ git = \"{url}\", rev = \"{rev}\" }}"))
        .collect();
    fs::write(
        dir.join("Cargo.toml"),
        format!(
            "[package]\nname = \"consumer\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{}\n",
            lines.join("\n")
        ),
    )
    .unwrap();
    fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
    repo(dir, &[]);
    dir.to_path_buf()
}

/// Commit a change in `dir` (a clone) that its upstream does not have;
/// returns the new head rev.
pub fn local_commit(dir: &Path) -> String {
    fs::write(dir.join("LOCAL"), "unpushed\n").unwrap();
    git(dir, &["add", "LOCAL"]);
    git(dir, &["commit", "-q", "-m", "unpushed"]);
    git(dir, &["rev-parse", "HEAD"])
}
