//! Git exports repository-locating variables into the hooks it runs. The
//! verbs run from those hooks, in a linked worktree, against OTHER
//! repositories (the dependency checkouts), so each git call must be located
//! only by its own directory. Here the variables are set the way git sets
//! them for a hook in a linked worktree, and the verbs must behave as if run
//! from a plain shell.
//!
//! The one variable that is kept is `GIT_INDEX_FILE` for staging: for
//! `git commit <paths>` or `-a` git runs pre-commit against a temporary index,
//! and what is added to any other index is not committed.

mod common;

use assert_cmd::Command;
use common::{clone, consumer_of, git, upstream};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const CONSUMER_KEY: &str = "github.com/acme/consumer";

struct Fx {
    tmp: TempDir,
    consumer: PathBuf,
    wt: PathBuf,
    dep_first: String,
}

impl Fx {
    /// A consumer pinning `dep`, a linked worktree `wt` of it, one dependency
    /// checkout `search/dep/main`, and a home config naming it for the consumer.
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let (_, dep_url, dep_first) = upstream(&tmp.path().join("up/dep"), "dep");
        clone(&dep_url, &tmp.path().join("search/dep/main"));
        let consumer = consumer_of(
            &tmp.path().join("consumer"),
            &[("dep", &dep_url, &dep_first)],
        );
        git(
            &consumer,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/acme/consumer.git",
            ],
        );
        fs::write(consumer.join(".gitignore"), "target\n").unwrap();
        let cargo = |args: &[&str]| {
            let out = std::process::Command::new(std::env::var("CARGO").unwrap_or("cargo".into()))
                .args(args)
                .current_dir(&consumer)
                .env("CARGO_HOME", tmp.path().join("cargo-home"))
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        cargo(&["generate-lockfile"]);
        git(&consumer, &["add", "-A"]);
        git(&consumer, &["commit", "-q", "-m", "consumer"]);
        let wt = tmp.path().join("agent-wt");
        git(
            &consumer,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feature-x",
                wt.to_str().unwrap(),
            ],
        );
        let cfg = tmp.path().join("xdg/local-pins/config.toml");
        fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        fs::write(
            cfg,
            format!(
                "schema_version = 1\nsearch_paths = [\"{}\"]\n[local.\"{CONSUMER_KEY}\"]\ndep = \"dep/main\"\n",
                tmp.path().join("search").display()
            ),
        )
        .unwrap();
        Fx {
            tmp,
            consumer,
            wt,
            dep_first,
        }
    }

    /// The linked worktree's own git directory.
    fn gitdir(&self) -> PathBuf {
        PathBuf::from(git(&self.wt, &["rev-parse", "--absolute-git-dir"]))
    }

    /// The command in the linked worktree, with git's hook variables set.
    /// `index` is the GIT_INDEX_FILE git hands the hook.
    fn hook_cmd(&self, args: &[&str], index: &Path) -> Command {
        let gitdir = self.gitdir();
        let mut cmd = Command::cargo_bin("cargo-local-pins").unwrap();
        cmd.arg("local-pins")
            .args(args)
            .current_dir(&self.wt)
            .env("XDG_CONFIG_HOME", self.tmp.path().join("xdg"))
            .env("CARGO_HOME", self.tmp.path().join("cargo-home"))
            .env_remove("RUST_LOG")
            .env("GIT_DIR", &gitdir)
            .env("GIT_COMMON_DIR", self.consumer.join(".git"))
            .env("GIT_WORK_TREE", &self.wt)
            .env("GIT_PREFIX", "")
            .env("GIT_INDEX_FILE", index)
            .env("GIT_OBJECT_DIRECTORY", self.consumer.join(".git/objects"))
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", "")
            .env("GIT_NAMESPACE", "hooks");
        cmd
    }

    fn real_index(&self) -> PathBuf {
        self.gitdir().join("index")
    }

    /// A new commit upstream, fast-forwarded into `dep/main`; its head.
    fn advance(&self) -> String {
        let up = self.tmp.path().join("up/dep");
        fs::write(up.join("NEWS"), "news\n").unwrap();
        git(&up, &["add", "NEWS"]);
        git(&up, &["commit", "-q", "-m", "news"]);
        let co = self.tmp.path().join("search/dep/main");
        git(&co, &["pull", "-q", "--ff-only"]);
        git(&co, &["rev-parse", "HEAD"])
    }

    fn staged(&self) -> Vec<String> {
        git(&self.wt, &["diff", "--cached", "--name-only"])
            .lines()
            .map(String::from)
            .collect()
    }
}

#[test]
fn test_config_show_in_a_linked_worktree_under_hook_variables_finds_the_checkout() {
    let f = Fx::new();

    let out = f
        .hook_cmd(&["config", "show", "--format", "json"], &f.real_index())
        .assert()
        .success()
        .get_output()
        .clone();

    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let dep = v["value"]["dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "dep")
        .unwrap()
        .clone();
    assert_eq!(dep["checkout"]["label"], "dep/main", "{v}");
}

#[test]
fn test_reapply_in_a_linked_worktree_under_hook_variables_patches() {
    let f = Fx::new();
    assert!(!f.wt.join(".cargo/local-pins.toml").exists());

    f.hook_cmd(&["--reapply"], &f.real_index())
        .assert()
        .success();

    let patch = fs::read_to_string(f.wt.join(".cargo/local-pins.toml")).unwrap();
    let co = f.tmp.path().join("search/dep/main").canonicalize().unwrap();
    assert!(patch.contains(co.to_str().unwrap()), "{patch}");
}

#[test]
fn test_repin_stage_in_a_linked_worktree_under_hook_variables_stages_the_pins() {
    let f = Fx::new();
    let head = f.advance();

    f.hook_cmd(&["repin", "--stage"], &f.real_index())
        .assert()
        .success();

    let manifest = fs::read_to_string(f.wt.join("Cargo.toml")).unwrap();
    assert!(
        manifest.contains(&head) && !manifest.contains(&f.dep_first),
        "{manifest}"
    );
    assert_eq!(f.staged(), ["Cargo.lock", "Cargo.toml"]);
}

// `git commit <paths>` runs pre-commit with GIT_INDEX_FILE naming a temporary
// index; staging into the real one would not be committed.
#[test]
fn test_repin_stage_adds_to_the_index_git_hands_the_hook() {
    let f = Fx::new();
    f.advance();
    let temp_index = f.gitdir().join("next-index-1.lock");
    fs::copy(f.real_index(), &temp_index).unwrap();

    f.hook_cmd(&["repin", "--stage"], &temp_index)
        .assert()
        .success();

    assert!(f.staged().is_empty(), "the real index is untouched");
    let in_temp = git(&f.wt, &["diff", "--cached", "--name-only"]);
    assert_eq!(in_temp, "");
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(&f.wt)
        .args(["diff", "--cached", "--name-only"])
        .env("GIT_INDEX_FILE", &temp_index)
        .output()
        .unwrap();
    let names = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        names.lines().collect::<Vec<_>>(),
        ["Cargo.lock", "Cargo.toml"]
    );
}
