//! End to end: the real binary against real git repos and real `cargo metadata`.
//!
//! Each test builds, in a temp dir:
//!   upstream/        a committed repo holding crate `dep`  (the pinned git source)
//!   search/...       clones of upstream, whose `origin` is upstream's file:// URL
//!   consumer/        a crate depending on `dep = { git = <upstream>, rev = <head> }`
//! and runs `cargo local-pins` in `consumer/`. stdin is not a terminal, so the tool
//! never prompts.

mod common;

use assert_cmd::Command;
use common::{clone, consumer, upstream};
use local_pins::errmsg;
use local_pins::render::{Patch, render};
use predicates::prelude::*;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

struct Fixture {
    tmp: TempDir,
    url: String,
    consumer: PathBuf,
}

impl Fixture {
    /// upstream + consumer, plus one clone per label under search/.
    fn new(clones: &[&str]) -> Self {
        let tmp = TempDir::new().unwrap();
        let (_, url, rev) = upstream(&tmp.path().join("upstream"), "dep");
        for label in clones {
            clone(&url, &tmp.path().join("search").join(label));
        }
        let consumer = consumer(&tmp.path().join("consumer"), "dep", &url, &rev);
        Fixture { tmp, url, consumer }
    }

    fn search(&self) -> PathBuf {
        self.tmp.path().join("search")
    }

    fn clone_path(&self, label: &str) -> PathBuf {
        self.search().join(label)
    }

    /// The binary, run in `dir` as cargo runs a subcommand (`cargo local-pins
    /// ...` execs `cargo-local-pins local-pins ...`), isolated from the user's
    /// config and cargo home.
    fn cmd_in(&self, dir: &Path) -> Command {
        let mut cmd = Command::cargo_bin("cargo-local-pins").unwrap();
        cmd.args(["local-pins", "--format", "text"])
            .current_dir(dir)
            .env("XDG_CONFIG_HOME", self.tmp.path().join("xdg"))
            .env("CARGO_HOME", self.tmp.path().join("cargo-home"))
            .env_remove("RUST_LOG");
        cmd
    }

    fn cmd(&self) -> Command {
        self.cmd_in(&self.consumer)
    }

    fn apply(&self, extra: &[&str]) -> assert_cmd::assert::Assert {
        let search = self.search();
        let mut args = vec!["--search-path", search.to_str().unwrap()];
        args.extend_from_slice(extra);
        self.cmd().args(args).assert()
    }

    fn read(&self, rel: &str) -> Option<String> {
        fs::read_to_string(self.consumer.join(rel)).ok()
    }

    fn expected_patch(&self, label: &str) -> String {
        render(&[Patch {
            url: self.url.clone(),
            name: "dep".into(),
            path: self.clone_path(label),
        }])
    }

    /// Where cargo now resolves `dep` from: its manifest's directory, and
    /// whether its source is still git.
    fn resolved_dep(&self) -> (PathBuf, bool) {
        let out = std::process::Command::new(std::env::var("CARGO").unwrap_or("cargo".into()))
            .args(["metadata", "--format-version", "1"])
            .current_dir(&self.consumer)
            .env("CARGO_HOME", self.tmp.path().join("cargo-home"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let meta: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let pkg = meta["packages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "dep")
            .unwrap();
        let dir = Path::new(pkg["manifest_path"].as_str().unwrap())
            .parent()
            .unwrap()
            .to_path_buf();
        (dir, pkg["source"].is_string())
    }
}

// ---- the common path -------------------------------------------------------

#[test]
fn test_apply_single_checkout_patches_dep_to_it() {
    let f = Fixture::new(&["dev/dep"]);

    f.apply(&["--yes"])
        .success()
        .stdout(predicate::str::contains("dep").and(predicate::str::contains("dev/dep")));

    assert_eq!(f.resolved_dep(), (f.clone_path("dev/dep"), false));
}

#[test]
fn test_apply_writes_patch_file_include_and_gitignore() {
    let f = Fixture::new(&["dev/dep"]);

    f.apply(&["--yes"]).success();

    assert_eq!(
        f.read(".cargo/local-pins.toml"),
        Some(f.expected_patch("dev/dep"))
    );
    assert_eq!(
        f.read(".cargo/config.toml").as_deref(),
        Some("include = [{ path = \"local-pins.toml\", optional = true }]\n")
    );
    assert_eq!(
        f.read(".gitignore").as_deref(),
        Some("/.cargo/local-pins.toml\n")
    );
}

#[test]
fn test_apply_twice_changes_nothing_the_second_time() {
    let f = Fixture::new(&["dev/dep"]);
    f.apply(&["--yes"]).success();
    let before = (
        f.read(".cargo/local-pins.toml"),
        f.read(".cargo/config.toml"),
        f.read(".gitignore"),
    );

    f.apply(&["--yes"]).success();

    assert_eq!(
        (
            f.read(".cargo/local-pins.toml"),
            f.read(".cargo/config.toml"),
            f.read(".gitignore")
        ),
        before
    );
}

#[test]
fn test_apply_says_it_added_the_include_and_the_gitignore_entry() {
    let f = Fixture::new(&["dev/dep"]);

    f.apply(&["--yes"]).success().stdout(
        predicate::str::contains(errmsg::INCLUDE_ADDED)
            .and(predicate::str::contains(errmsg::GITIGNORE_ADDED)),
    );
}

#[test]
fn test_apply_again_does_not_repeat_the_include_notice() {
    let f = Fixture::new(&["dev/dep"]);
    f.apply(&["--yes"]).success();

    f.apply(&["--yes"]).success().stdout(
        predicate::str::contains(errmsg::INCLUDE_ADDED)
            .not()
            .and(predicate::str::contains(errmsg::GITIGNORE_ADDED).not()),
    );
}

#[test]
fn test_apply_dry_run_says_it_would_add_the_include() {
    let f = Fixture::new(&["dev/dep"]);

    f.apply(&["--dry-run"])
        .success()
        .stdout(predicate::str::contains(errmsg::INCLUDE_ADDED));

    assert_eq!(f.read(".cargo/config.toml"), None);
}

#[test]
fn test_apply_json_lists_the_config_files_it_edited() {
    let f = Fixture::new(&["dev/dep"]);
    let search = f.search();

    let out = Command::cargo_bin("cargo-local-pins")
        .unwrap()
        .args(["local-pins", "--format", "json", "--yes"])
        .args(["--search-path", search.to_str().unwrap()])
        .current_dir(&f.consumer)
        .env("XDG_CONFIG_HOME", f.tmp.path().join("xdg"))
        .env("CARGO_HOME", f.tmp.path().join("cargo-home"))
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let v = &v["value"];

    assert_eq!(
        v["config_edits"],
        serde_json::json!([".cargo/config.toml", ".gitignore"])
    );
}

#[test]
fn test_apply_preserves_existing_cargo_config_and_gitignore() {
    let f = Fixture::new(&["dev/dep"]);
    fs::create_dir_all(f.consumer.join(".cargo")).unwrap();
    fs::write(
        f.consumer.join(".cargo/config.toml"),
        "# team config\n[build]\njobs = 2\n",
    )
    .unwrap();
    fs::write(f.consumer.join(".gitignore"), "/target\n").unwrap();

    f.apply(&["--yes"]).success();

    let config = f.read(".cargo/config.toml").unwrap();
    assert!(
        config.contains("# team config") && config.contains("jobs = 2"),
        "{config}"
    );
    assert!(config.contains("local-pins.toml"), "{config}");
    assert_eq!(
        f.read(".gitignore").as_deref(),
        Some("/target\n/.cargo/local-pins.toml\n")
    );
}

#[test]
fn test_apply_from_a_workspace_member_writes_at_workspace_root() {
    let tmp = TempDir::new().unwrap();
    let (_, url, rev) = upstream(&tmp.path().join("upstream"), "dep");
    clone(&url, &tmp.path().join("search/dep"));
    let ws = tmp.path().join("ws");
    consumer(&ws.join("member"), "dep", &url, &rev);
    fs::remove_dir_all(ws.join("member/.git")).unwrap();
    fs::write(
        ws.join("Cargo.toml"),
        "[workspace]\nmembers = [\"member\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    common::repo(&ws, &[]);
    let f = Fixture {
        tmp,
        url,
        consumer: ws.clone(),
    };

    f.cmd_in(&ws.join("member"))
        .args(["--search-path", f.search().to_str().unwrap(), "--yes"])
        .assert()
        .success();

    assert!(ws.join(".cargo/local-pins.toml").exists());
    assert!(ws.join(".gitignore").exists());
    assert!(!ws.join("member/.cargo").exists());
}

// ---- multiple checkouts ----------------------------------------------------

#[test]
fn test_apply_multiple_checkouts_without_pick_fails_listing_them() {
    let f = Fixture::new(&["dev/dep", "wt/dep"]);

    f.apply(&["--yes"]).failure().stderr(
        predicate::str::contains("dev/dep")
            .and(predicate::str::contains("wt/dep"))
            .and(predicate::str::contains("--pick")),
    );

    assert_eq!(f.read(".cargo/local-pins.toml"), None);
    assert_eq!(f.read(".cargo/config.toml"), None);
    assert_eq!(f.read(".gitignore"), None);
}

#[test]
fn test_apply_pick_by_label_chooses_that_checkout() {
    let f = Fixture::new(&["dev/dep", "wt/dep"]);

    f.apply(&["--yes", "--pick", "wt/dep"]).success();

    assert_eq!(f.resolved_dep(), (f.clone_path("wt/dep"), false));
}

#[test]
fn test_apply_pick_scoped_to_a_crate() {
    let f = Fixture::new(&["dev/dep", "wt/dep"]);

    f.apply(&["--yes", "--pick", "dep=dev/dep"]).success();

    assert_eq!(f.resolved_dep(), (f.clone_path("dev/dep"), false));
}

#[test]
fn test_apply_unknown_pick_fails_and_writes_nothing() {
    let f = Fixture::new(&["dev/dep", "wt/dep"]);

    f.apply(&["--yes", "--pick", "nope"])
        .failure()
        .stderr(predicate::str::contains("nope"));

    assert_eq!(f.read(".cargo/local-pins.toml"), None);
}

// ---- confirmation and dry run ----------------------------------------------

#[test]
fn test_apply_dry_run_prints_patch_and_writes_nothing() {
    let f = Fixture::new(&["dev/dep"]);

    f.apply(&["--dry-run"])
        .success()
        .stdout(predicate::str::contains(f.expected_patch("dev/dep")));

    assert_eq!(f.read(".cargo/local-pins.toml"), None);
    assert_eq!(f.read(".cargo/config.toml"), None);
    assert_eq!(f.read(".gitignore"), None);
}

#[test]
fn test_apply_without_terminal_or_yes_writes_nothing_and_says_yes() {
    let f = Fixture::new(&["dev/dep"]);

    f.apply(&[])
        .success()
        .stderr(predicate::str::contains("--yes"));

    assert_eq!(f.read(".cargo/local-pins.toml"), None);
}

// ---- nothing to do, and refusals --------------------------------------------

#[test]
fn test_apply_dep_without_local_checkout_is_left_pinned() {
    let f = Fixture::new(&[]);

    f.apply(&["--yes"])
        .success()
        .stdout(predicate::str::contains("dep"));

    assert_eq!(f.read(".cargo/local-pins.toml"), None);
    assert!(f.resolved_dep().1, "still from git");
}

#[test]
fn test_apply_outside_a_cargo_project_fails() {
    let f = Fixture::new(&["dev/dep"]);
    let empty = f.tmp.path().join("empty");
    fs::create_dir_all(&empty).unwrap();

    f.cmd_in(&empty)
        .args(["--search-path", f.search().to_str().unwrap(), "--yes"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            local_pins::errmsg::NOT_A_CARGO_PROJECT,
        ));
}

#[test]
fn test_apply_patch_cargo_does_not_use_fails_and_restores() {
    let f = Fixture::new(&["dev/dep"]);
    // The checkout's crate no longer satisfies the consumer's version requirement.
    let manifest = f.consumer.join("Cargo.toml");
    let text = fs::read_to_string(&manifest)
        .unwrap()
        .replace("rev =", "version = \"0.1\", rev =");
    fs::write(&manifest, text).unwrap();
    let dep_manifest = f.clone_path("dev/dep").join("Cargo.toml");
    let text = fs::read_to_string(&dep_manifest)
        .unwrap()
        .replace("0.1.0", "0.2.0");
    fs::write(&dep_manifest, text).unwrap();

    f.apply(&["--yes"])
        .failure()
        .stderr(predicate::str::contains(local_pins::errmsg::PATCH_NOT_USED));

    assert_eq!(f.read(".cargo/local-pins.toml"), None);
    assert!(f.resolved_dep().1, "still from git");
}

// ---- other subcommands -----------------------------------------------------

#[test]
fn test_clear_removes_patch_file_and_restores_git_source() {
    let f = Fixture::new(&["dev/dep"]);
    f.apply(&["--yes"]).success();

    f.cmd().arg("clear").assert().success();

    assert_eq!(f.read(".cargo/local-pins.toml"), None);
    assert!(
        f.read(".cargo/config.toml")
            .unwrap()
            .contains("local-pins.toml"),
        "include stays: it is optional"
    );
    assert!(f.resolved_dep().1, "back on git");
}

#[test]
fn test_scan_lists_checkouts_with_label_path_and_remote() {
    let f = Fixture::new(&["dev/dep", "wt/dep"]);

    f.cmd()
        .args(["scan", "--search-path", f.search().to_str().unwrap()])
        .assert()
        .success()
        .stdout(
            predicate::str::contains(format!(
                "dev/dep\t{}\t{}\n",
                f.clone_path("dev/dep").display(),
                f.url
            ))
            .and(predicate::str::contains(format!(
                "wt/dep\t{}\t{}\n",
                f.clone_path("wt/dep").display(),
                f.url
            ))),
        );
}

#[test]
fn test_search_path_defaults_to_config_file() {
    let f = Fixture::new(&["dev/dep"]);
    let cfg = f.tmp.path().join("xdg/local-pins");
    fs::create_dir_all(&cfg).unwrap();
    fs::write(
        cfg.join("config.toml"),
        format!("search_paths = [\"{}\"]\n", f.search().display()),
    )
    .unwrap();

    f.cmd().arg("--yes").assert().success();

    assert_eq!(f.resolved_dep(), (f.clone_path("dev/dep"), false));
}
