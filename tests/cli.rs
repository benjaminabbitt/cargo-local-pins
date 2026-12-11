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

    /// `apply` with `--search-path search/` and `extra`, as json.
    fn apply_json(&self, extra: &[&str]) -> serde_json::Value {
        let search = self.search();
        let mut args = vec!["--search-path", search.to_str().unwrap()];
        args.extend_from_slice(extra);
        self.json(&args)
    }

    /// The binary with `args`, as json: the envelope's `value`.
    fn json(&self, args: &[&str]) -> serde_json::Value {
        let out = Command::cargo_bin("cargo-local-pins")
            .unwrap()
            .args(["local-pins", "--format", "json"])
            .args(args)
            .current_dir(&self.consumer)
            .env("XDG_CONFIG_HOME", self.tmp.path().join("xdg"))
            .env("CARGO_HOME", self.tmp.path().join("cargo-home"))
            .env_remove("RUST_LOG")
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let v: serde_json::Value = serde_json::from_slice(&out)
            .unwrap_or_else(|e| panic!("not json ({e}): {}", String::from_utf8_lossy(&out)));
        v["value"].clone()
    }

    /// Put the consumer on a branch no checkout is on, so branch pairing
    /// chooses nothing and the rules after it decide.
    fn unpair(&self) {
        common::git(
            &self.consumer,
            &["checkout", "-q", "-b", "no-checkout-has-this"],
        );
    }

    /// A linked worktree of the clone `label`, at `search/<worktree>` on a
    /// new branch of the same name.
    fn worktree(&self, label: &str, worktree: &str) {
        common::git(
            &self.clone_path(label),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                worktree,
                self.clone_path(worktree).to_str().unwrap(),
            ],
        );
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
fn test_apply_multiple_checkouts_without_pick_skips_the_dependency_listing_them() {
    let f = Fixture::new(&["dev/dep", "wt/dep"]);

    f.apply(&["--yes"]).success().stdout(
        predicate::str::contains("skip")
            .and(predicate::str::contains("dev/dep"))
            .and(predicate::str::contains("wt/dep"))
            .and(predicate::str::contains(errmsg::SKIPPED_AMBIGUOUS)),
    );

    assert_eq!(f.read(".cargo/local-pins.toml"), None);
    assert_eq!(f.read(".cargo/config.toml"), None);
    assert_eq!(f.read(".gitignore"), None);
}

#[test]
fn test_apply_json_keeps_a_skipped_dependency_as_ambiguous_with_its_checkouts() {
    let f = Fixture::new(&["dev/dep", "wt/dep"]);

    let v = f.apply_json(&["--yes"]);

    let kept = &v["kept"][0];
    assert_eq!(kept["name"], "dep", "{v}");
    assert_eq!(kept["reason"], "ambiguous", "{v}");
    assert_eq!(
        kept["checkouts"],
        serde_json::json!(["dev/dep", "wt/dep"]),
        "{v}"
    );
}

// ---- a primary checkout and its worktrees ------------------------------------

#[test]
fn test_apply_primary_checkout_beats_its_own_worktrees() {
    let f = Fixture::new(&["dep"]);
    f.worktree("dep", "dep--a");
    f.worktree("dep", "dep--b");
    f.unpair();

    let v = f.apply_json(&["--yes"]);

    assert_eq!(v["patched"][0]["label"], "dep", "{v}");
    assert_eq!(v["patched"][0]["rule"], "primary", "{v}");
    assert_eq!(f.resolved_dep(), (f.clone_path("dep"), false));
}

#[test]
fn test_apply_primary_rule_does_not_choose_between_independent_clones() {
    let f = Fixture::new(&["dep", "other/dep"]);
    f.worktree("dep", "dep--a");
    f.unpair();

    let v = f.apply_json(&["--yes"]);

    assert_eq!(v["kept"][0]["reason"], "ambiguous", "{v}");
    assert_eq!(
        v["kept"][0]["checkouts"],
        serde_json::json!(["dep", "dep--a", "other/dep"]),
        "{v}"
    );
    assert_eq!(f.read(".cargo/local-pins.toml"), None);
}

#[test]
fn test_apply_pick_still_chooses_a_worktree_over_its_primary() {
    let f = Fixture::new(&["dep"]);
    f.worktree("dep", "dep--a");
    f.unpair();

    f.apply(&["--yes", "--pick", "dep--a"]).success();

    assert_eq!(f.resolved_dep(), (f.clone_path("dep--a"), false));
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
    assert!(f.resolved_dep().1, "back on git");
}

#[test]
fn test_clear_accepts_yes_short_and_long() {
    for flag in ["-y", "--yes"] {
        let f = Fixture::new(&["dev/dep"]);
        f.apply(&["--yes"]).success();

        f.cmd().args(["clear", flag]).assert().success();

        assert_eq!(f.read(".cargo/local-pins.toml"), None, "{flag}");
    }
}

#[test]
fn test_clear_removes_the_config_and_gitignore_apply_created() {
    let f = Fixture::new(&["dev/dep"]);
    f.apply(&["--yes"]).success();

    f.cmd().arg("clear").assert().success();

    assert_eq!(f.read(".cargo/config.toml"), None);
    assert_eq!(f.read(".gitignore"), None);
    assert!(
        !f.consumer.join(".cargo").exists(),
        ".cargo was apply's: it goes"
    );
}

#[test]
fn test_clear_puts_an_existing_config_and_gitignore_back_to_their_text() {
    let f = Fixture::new(&["dev/dep"]);
    let config = "# team config\n[build]\njobs = 2\n";
    fs::create_dir_all(f.consumer.join(".cargo")).unwrap();
    fs::write(f.consumer.join(".cargo/config.toml"), config).unwrap();
    fs::write(f.consumer.join(".gitignore"), "/target\n").unwrap();
    f.apply(&["--yes"]).success();

    f.cmd().arg("clear").assert().success();

    assert_eq!(f.read(".cargo/config.toml").as_deref(), Some(config));
    assert_eq!(f.read(".gitignore").as_deref(), Some("/target\n"));
}

#[test]
fn test_clear_leaves_an_include_and_gitignore_line_that_were_there_before_apply() {
    let f = Fixture::new(&["dev/dep"]);
    let config = "include = [{ path = \"local-pins.toml\", optional = true }]\n";
    let ignore = "/target\n/.cargo/local-pins.toml\n";
    fs::create_dir_all(f.consumer.join(".cargo")).unwrap();
    fs::write(f.consumer.join(".cargo/config.toml"), config).unwrap();
    fs::write(f.consumer.join(".gitignore"), ignore).unwrap();
    f.apply(&["--yes"]).success();

    f.cmd().arg("clear").assert().success();

    assert_eq!(f.read(".cargo/config.toml").as_deref(), Some(config));
    assert_eq!(f.read(".gitignore").as_deref(), Some(ignore));
}

#[test]
fn test_clear_after_a_second_apply_still_removes_what_the_first_added() {
    let f = Fixture::new(&["dev/dep"]);
    f.apply(&["--yes"]).success();
    f.apply(&["--yes"]).success();

    f.cmd().arg("clear").assert().success();

    assert_eq!(f.read(".cargo/config.toml"), None);
    assert_eq!(f.read(".gitignore"), None);
}

#[test]
fn test_clear_keeps_edits_made_after_apply() {
    let f = Fixture::new(&["dev/dep"]);
    fs::create_dir_all(f.consumer.join(".cargo")).unwrap();
    fs::write(f.consumer.join(".cargo/config.toml"), "[build]\njobs = 2\n").unwrap();
    fs::write(f.consumer.join(".gitignore"), "/target\n").unwrap();
    f.apply(&["--yes"]).success();
    let mut config = f.read(".cargo/config.toml").unwrap();
    config.push_str("\n[net]\nretry = 3\n");
    fs::write(f.consumer.join(".cargo/config.toml"), config).unwrap();
    let mut ignore = f.read(".gitignore").unwrap();
    ignore.push_str("/dist\n");
    fs::write(f.consumer.join(".gitignore"), ignore).unwrap();

    f.cmd().arg("clear").assert().success();

    let config = f.read(".cargo/config.toml").unwrap();
    assert!(
        config.contains("jobs = 2") && config.contains("retry = 3"),
        "{config}"
    );
    assert!(!config.contains("local-pins.toml"), "{config}");
    assert_eq!(f.read(".gitignore").as_deref(), Some("/target\n/dist\n"));
}

#[test]
fn test_clear_json_lists_the_config_files_it_reverted() {
    let f = Fixture::new(&["dev/dep"]);
    f.apply(&["--yes"]).success();

    let v = f.json(&["clear"]);

    assert_eq!(
        v["config_reverted"],
        serde_json::json!([".cargo/config.toml", ".gitignore"]),
        "{v}"
    );
}

#[test]
fn test_clear_twice_reverts_nothing_the_second_time() {
    let f = Fixture::new(&["dev/dep"]);
    f.apply(&["--yes"]).success();
    f.cmd().arg("clear").assert().success();

    let v = f.json(&["clear"]);

    assert_eq!(v["config_reverted"], serde_json::json!([]), "{v}");
    assert_eq!(f.read(".gitignore"), None);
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
