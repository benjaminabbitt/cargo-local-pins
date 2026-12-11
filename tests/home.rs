//! The home config and the resolution order: which dependencies are
//! developed locally, and which checkout each one gets in a given worktree.
//!
//! Each test builds, in a temp dir:
//!   up/dep, up/other   upstream repos holding crates `dep` and `other`
//!   search/dep/main    a clone of dep on `main`, with a second worktree
//!   search/dep/feature-x   of it on branch `feature-x`
//!   consumer/          a committed crate pinning both, its origin
//!                      https://github.com/acme/consumer.git
//!   xdg/local-pins/config.toml   the home config, written by each test

mod common;

use assert_cmd::Command;
use common::{clone, consumer_of, git, local_commit, upstream};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const CONSUMER_KEY: &str = "github.com/acme/consumer";

struct Fx {
    tmp: TempDir,
    dep_url: String,
    dep_first: String,
    other_url: String,
    other_first: String,
    consumer: PathBuf,
}

impl Fx {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let (_, dep_url, dep_first) = upstream(&tmp.path().join("up/dep"), "dep");
        let (_, other_url, other_first) = upstream(&tmp.path().join("up/other"), "other");
        let main = clone(&dep_url, &tmp.path().join("search/dep/main"));
        git(
            &main,
            &["worktree", "add", "-q", "-b", "feature-x", "../feature-x"],
        );
        clone(&other_url, &tmp.path().join("search/other/main"));
        let consumer = consumer_of(
            &tmp.path().join("consumer"),
            &[
                ("dep", &dep_url, &dep_first),
                ("other", &other_url, &other_first),
            ],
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
        let f = Fx {
            tmp,
            dep_url,
            dep_first,
            other_url,
            other_first,
            consumer,
        };
        f.cargo(&f.consumer, &["generate-lockfile"]);
        git(&f.consumer, &["add", "-A"]);
        git(&f.consumer, &["commit", "-q", "-m", "consumer"]);
        f.config("");
        f
    }

    fn cargo(&self, dir: &Path, args: &[&str]) {
        let out = std::process::Command::new(std::env::var("CARGO").unwrap_or("cargo".into()))
            .args(args)
            .current_dir(dir)
            .env("CARGO_HOME", self.tmp.path().join("cargo-home"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "cargo {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn search(&self) -> PathBuf {
        self.tmp.path().join("search")
    }

    fn config_path(&self) -> PathBuf {
        self.tmp.path().join("xdg/local-pins/config.toml")
    }

    /// The home config: stamped, searching `search/`, then `body`.
    fn config(&self, body: &str) {
        let path = self.config_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            format!(
                "schema_version = 1\nsearch_paths = [\"{}\"]\n{body}",
                self.search().display()
            ),
        )
        .unwrap();
    }

    fn cmd(&self, dir: &Path, args: &[&str]) -> Command {
        let mut cmd = Command::cargo_bin("cargo-local-pins").unwrap();
        cmd.arg("local-pins")
            .args(args)
            .current_dir(dir)
            .env("XDG_CONFIG_HOME", self.tmp.path().join("xdg"))
            .env("CARGO_HOME", self.tmp.path().join("cargo-home"))
            .env_remove("RUST_LOG");
        cmd
    }

    /// `config show --format json` in `dir`.
    fn show_in(&self, dir: &Path, extra: &[&str]) -> Value {
        let mut args = vec!["config", "show", "--format", "json"];
        args.extend_from_slice(extra);
        let out = self.cmd(dir, &args).assert().success().get_output().clone();
        let v: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("not json ({e}): {}", String::from_utf8_lossy(&out.stdout)));
        assert_eq!(v["type"], "local-pins.cli.v1.ConfigShow", "{v}");
        v["value"].clone()
    }

    fn show(&self, extra: &[&str]) -> Value {
        self.show_in(&self.consumer, extra)
    }

    fn read(&self, dir: &Path, rel: &str) -> String {
        fs::read_to_string(dir.join(rel)).unwrap()
    }

    fn checkout(&self, label: &str) -> PathBuf {
        self.search().join(label)
    }

    /// A new commit upstream, fast-forwarded into the checkout `label`.
    fn advance(&self, upstream: &str, label: &str) -> String {
        let up = self.tmp.path().join("up").join(upstream);
        fs::write(up.join("NEWS"), format!("{label}\n")).unwrap();
        git(&up, &["add", "NEWS"]);
        git(&up, &["commit", "-q", "-m", "news"]);
        let co = self.checkout(label);
        git(&co, &["pull", "-q", "--ff-only"]);
        git(&co, &["rev-parse", "HEAD"])
    }
}

/// The consumer on a branch no dependency checkout is on, so pairing finds
/// nothing and the rules below it decide. (On `main` it would pair with the
/// dependencies' own `main` checkouts, which is rule 3 working.)
fn unpair(f: &Fx) {
    git(
        &f.consumer,
        &["checkout", "-q", "-b", "no-checkout-has-this"],
    );
}

fn row<'a>(shown: &'a Value, name: &str) -> &'a Value {
    shown["dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {shown}"))
}

fn stderr_of(a: &assert_cmd::assert::Assert) -> String {
    String::from_utf8(a.get_output().stderr.clone()).unwrap()
}

// ---- the resolution order, one rule winning at a time -------------------------

#[test]
fn test_show_names_an_explicit_pick_as_the_rule() {
    let f = Fx::new();
    f.config("[local.\"*\"]\ndep = \"main\"\n");

    let shown = f.show(&["--pick", "dep/feature-x"]);

    let dep = row(&shown, "dep");
    assert_eq!(dep["rule"], "pick", "{shown}");
    assert_eq!(dep["checkout"]["label"], "dep/feature-x");
}

#[test]
fn test_the_sticky_patch_beats_pairing_and_the_config_label() {
    let f = Fx::new();
    f.config("[local.\"*\"]\ndep = \"feature-x\"\n");
    f.cmd(&f.consumer, &["--yes", "--pick", "dep/main", "dep"])
        .assert()
        .success();
    git(&f.consumer, &["checkout", "-q", "-b", "feature-x"]);

    let shown = f.show(&[]);

    let dep = row(&shown, "dep");
    assert_eq!(dep["rule"], "patch", "{shown}");
    assert_eq!(dep["checkout"]["label"], "dep/main");
}

#[test]
fn test_an_explicit_pick_beats_the_sticky_patch() {
    let f = Fx::new();
    f.cmd(&f.consumer, &["--yes", "--pick", "dep/main", "dep"])
        .assert()
        .success();

    let shown = f.show(&["--pick", "dep/feature-x"]);

    let dep = row(&shown, "dep");
    assert_eq!(dep["rule"], "pick", "{shown}");
    assert_eq!(dep["checkout"]["label"], "dep/feature-x");
}

#[test]
fn test_pairing_wins_over_the_config_label() {
    let f = Fx::new();
    f.config(&format!("[local.\"{CONSUMER_KEY}\"]\ndep = \"dep/main\"\n"));
    git(&f.consumer, &["checkout", "-q", "-b", "feature-x"]);

    let shown = f.show(&[]);

    let dep = row(&shown, "dep");
    assert_eq!(dep["rule"], "branch", "{shown}");
    assert_eq!(dep["checkout"]["label"], "dep/feature-x");
    assert_eq!(shown["consumer"]["branch"], "feature-x");
}

#[test]
fn test_no_checkout_on_the_consumers_branch_falls_through_to_the_project_entry() {
    let f = Fx::new();
    f.config(&format!(
        "[local.\"{CONSUMER_KEY}\"]\ndep = \"dep/main\"\n[local.\"*\"]\ndep = \"dep/feature-x\"\n"
    ));
    git(
        &f.consumer,
        &["checkout", "-q", "-b", "no-such-branch-over-there"],
    );

    let shown = f.show(&[]);

    let dep = row(&shown, "dep");
    assert_eq!(dep["rule"], "config-project", "{shown}");
    assert_eq!(dep["checkout"]["label"], "dep/main");
}

#[test]
fn test_the_every_project_entry_is_the_last_label_rule() {
    let f = Fx::new();
    f.config("[local.\"*\"]\ndep = \"dep/feature-x\"\n");
    unpair(&f);

    let shown = f.show(&[]);

    let dep = row(&shown, "dep");
    assert_eq!(dep["rule"], "config-every-project", "{shown}");
    assert_eq!(dep["checkout"]["label"], "dep/feature-x");
}

#[test]
fn test_a_label_matching_a_checkout_and_its_worktrees_chooses_the_primary() {
    let f = Fx::new();
    // `dep` matches dep/main and its linked worktree dep/feature-x.
    f.config("[local.\"*\"]\ndep = \"dep\"\n");
    unpair(&f);

    let shown = f.show(&[]);

    let dep = row(&shown, "dep");
    assert_eq!(dep["rule"], "primary", "{shown}");
    assert_eq!(dep["checkout"]["label"], "dep/main");
}

#[test]
fn test_a_detached_consumer_head_does_not_pair() {
    let f = Fx::new();
    f.config("[local.\"*\"]\ndep = \"dep/main\"\n");
    // The dependency has a checkout on a branch named like the detached
    // consumer's `HEAD` would read; detached pairs with nothing.
    git(&f.consumer, &["checkout", "-q", "--detach"]);

    let shown = f.show(&[]);

    let dep = row(&shown, "dep");
    assert_eq!(dep["rule"], "config-every-project", "{shown}");
    assert_eq!(dep["checkout"]["label"], "dep/main");
    assert!(shown["consumer"]["branch"].is_null(), "{shown}");
}

#[test]
fn test_two_checkouts_on_the_consumers_branch_are_ambiguous_for_a_hook_and_a_script() {
    let f = Fx::new();
    f.config("[local.\"*\"]\ndep = \"dep\"\n");
    // A second clone, also on feature-x: pairing cannot choose.
    let second = clone(&f.dep_url, &f.search().join("elsewhere/dep-two"));
    git(&second, &["checkout", "-q", "-b", "feature-x"]);
    git(&f.consumer, &["checkout", "-q", "-b", "feature-x"]);

    let shown = f.show(&[]);
    assert_eq!(row(&shown, "dep")["rule"], "ambiguous", "{shown}");

    // The hook form skips that one dependency, in one line, and exits 0.
    let reapply = f.cmd(&f.consumer, &["--reapply"]).assert().success();
    let err = stderr_of(&reapply);
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.contains("dep") && err.contains("several"), "{err}");
    assert!(!f.consumer.join(".cargo/local-pins.toml").exists());

    // Off a terminal, the interactive form cannot prompt, so it refuses and
    // names the candidates.
    let refused = f
        .cmd(&f.consumer, &["--format", "text", "--yes"])
        .assert()
        .code(48);
    let err = stderr_of(&refused);
    assert!(
        err.contains("elsewhere/dep-two") && err.contains("dep/feature-x"),
        "{err}"
    );
}

#[test]
fn test_config_show_says_which_entry_a_label_came_from() {
    let f = Fx::new();
    f.config(&format!(
        "[local.\"{CONSUMER_KEY}\"]\ndep = \"dep/main\"\n[local.\"*\"]\nother = \"other/main\"\ndep = \"dep/feature-x\"\n"
    ));

    let shown = f.show(&[]);

    assert_eq!(shown["consumer"]["remote"], CONSUMER_KEY);
    assert_eq!(row(&shown, "dep")["config_entry"], "project");
    assert_eq!(row(&shown, "dep")["config_label"], "dep/main");
    assert_eq!(row(&shown, "other")["config_entry"], "every-project");
}

// ---- the target set -----------------------------------------------------------

#[test]
fn test_the_target_set_is_the_configs_dependencies_and_nothing_else() {
    let f = Fx::new();
    f.config("[local.\"*\"]\ndep = \"dep/main\"\n");

    let shown = f.show(&[]);

    let names: Vec<&str> = shown["dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["dep"], "{shown}");
}

#[test]
fn test_a_config_dependency_this_project_does_not_have_is_ignored() {
    let f = Fx::new();
    f.config("[local.\"*\"]\nnot-a-dependency-here = \"x\"\ndep = \"dep/main\"\n");

    let shown = f.show(&[]);

    assert_eq!(
        shown["dependencies"].as_array().unwrap().len(),
        1,
        "{shown}"
    );
}

#[test]
fn test_repin_with_no_names_moves_only_the_target_set() {
    let f = Fx::new();
    f.config("[local.\"*\"]\ndep = \"dep/main\"\n");
    let dep_head = f.advance("dep", "dep/main");
    let other_head = f.advance("other", "other/main");

    f.cmd(&f.consumer, &["repin"]).assert().success();

    let manifest = f.read(&f.consumer, "Cargo.toml");
    assert!(manifest.contains(&dep_head), "{manifest}");
    assert!(
        !manifest.contains(&other_head),
        "other must stay: {manifest}"
    );
    assert!(manifest.contains(&f.other_first), "{manifest}");
}

#[test]
fn test_repin_with_no_names_also_moves_what_this_worktrees_patch_holds() {
    let f = Fx::new();
    f.config("[local.\"*\"]\ndep = \"dep/main\"\n");
    f.cmd(&f.consumer, &["--yes", "other"]).assert().success();
    let dep_head = f.advance("dep", "dep/main");
    let other_head = f.advance("other", "other/main");

    f.cmd(&f.consumer, &["repin"]).assert().success();

    let manifest = f.read(&f.consumer, "Cargo.toml");
    assert!(manifest.contains(&dep_head), "{manifest}");
    assert!(manifest.contains(&other_head), "{manifest}");
}

#[test]
fn test_repin_with_nothing_configured_and_no_patch_does_nothing_and_says_so() {
    let f = Fx::new();
    f.advance("dep", "dep/main");

    let done = f.cmd(&f.consumer, &["repin", "--stage"]).assert().success();

    assert_eq!(
        f.read(&f.consumer, "Cargo.toml")
            .matches(&f.dep_first)
            .count(),
        1
    );
    let err = stderr_of(&done);
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.contains(local_pins::errmsg::REPIN_NO_TARGET), "{err}");
    assert!(err.contains("repin NAME"), "says how to name one: {err}");
}

#[test]
fn test_repin_stage_skips_an_ambiguous_dependency_with_one_line_and_moves_the_rest() {
    let f = Fx::new();
    f.config("[local.\"*\"]\ndep = \"dep\"\nother = \"other/main\"\n");
    // `dep` is ambiguous: no pairing, and the label `dep` matches a second,
    // independent clone besides dep/main and its own worktree.
    clone(&f.dep_url, &f.search().join("elsewhere/dep"));
    unpair(&f);
    f.advance("other", "other/main");

    let done = f.cmd(&f.consumer, &["repin", "--stage"]).assert().success();

    let err = stderr_of(&done);
    assert_eq!(
        err.lines().filter(|l| l.contains("dep")).count(),
        1,
        "{err}"
    );
    let manifest = f.read(&f.consumer, "Cargo.toml");
    assert!(manifest.contains(&f.dep_first), "{manifest}");
    assert!(!manifest.contains(&f.other_first), "{manifest}");
}

// ---- a transient worktree, end to end ------------------------------------------

#[test]
fn test_a_fresh_worktree_reapply_applies_the_configs_set_through_pairing() {
    let f = Fx::new();
    f.config(&format!(
        "[local.\"{CONSUMER_KEY}\"]\ndep = \"dep/main\"\nother = \"other/main\"\n"
    ));
    let wt = f.tmp.path().join("agent-wt");
    git(
        &f.consumer,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature-x",
            wt.to_str().unwrap(),
        ],
    );
    assert!(!wt.join(".cargo/local-pins.toml").exists());

    // post-checkout in the new worktree: no patch file yet.
    let done = f.cmd(&wt, &["--reapply"]).assert().success();

    let err = stderr_of(&done);
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.contains(".gitignore"), "{err}");
    let patch = f.read(&wt, ".cargo/local-pins.toml");
    let paired = f.checkout("dep/feature-x");
    let paired = paired.canonicalize().unwrap();
    assert!(patch.contains(paired.to_str().unwrap()), "pairing: {patch}");
    let main = f.checkout("other/main").canonicalize().unwrap();
    assert!(patch.contains(main.to_str().unwrap()), "config: {patch}");
}

#[test]
fn test_reaping_a_worktree_leaves_no_state_outside_it_and_its_git_dir() {
    let f = Fx::new();
    f.config("[local.\"*\"]\ndep = \"dep/main\"\n");
    let wt = f.tmp.path().join("agent-wt");
    git(
        &f.consumer,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature-x",
            wt.to_str().unwrap(),
        ],
    );
    f.cmd(&wt, &["--reapply"]).assert().success();
    let home_before = fs::read_to_string(f.config_path()).unwrap();

    git(
        &f.consumer,
        &["worktree", "remove", "--force", wt.to_str().unwrap()],
    );

    assert!(!wt.exists());
    let admin = f.consumer.join(".git/worktrees");
    assert!(
        !admin.exists() || fs::read_dir(&admin).unwrap().next().is_none(),
        "the per-worktree git dir (and the saved lock under it) is gone"
    );
    assert_eq!(fs::read_to_string(f.config_path()).unwrap(), home_before);
    assert!(!f.consumer.join(".cargo/local-pins.toml").exists());
}

#[test]
fn test_reapply_with_nothing_configured_and_no_patch_says_so_in_one_line() {
    let f = Fx::new();

    let done = f.cmd(&f.consumer, &["--reapply"]).assert().success();

    let err = stderr_of(&done);
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.contains("nothing to do"), "{err}");
    assert!(!f.consumer.join(".cargo/local-pins.toml").exists());
}

#[test]
fn test_reapply_names_in_one_line_each_tracked_file_it_edited() {
    let f = Fx::new();
    f.config("[local.\"*\"]\ndep = \"dep/main\"\n");
    fs::create_dir_all(f.consumer.join(".cargo")).unwrap();
    fs::write(f.consumer.join(".cargo/config.toml"), "[build]\n").unwrap();
    git(&f.consumer, &["add", "-A"]);
    git(&f.consumer, &["commit", "-q", "-m", "cargo config"]);

    let done = f.cmd(&f.consumer, &["--reapply"]).assert().success();

    let err = stderr_of(&done);
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.contains(".cargo/config.toml"), "{err}");
    assert!(err.contains(".gitignore"), "{err}");
    let edited = git(&f.consumer, &["diff", "--name-only"]);
    assert!(edited.contains(".gitignore"), "the edit is kept: {edited}");
}

#[test]
fn test_reapply_says_nothing_of_a_file_it_created_or_left_alone() {
    let f = Fx::new();
    f.config("[local.\"*\"]\ndep = \"dep/main\"\n");
    fs::write(
        f.consumer.join(".gitignore"),
        "target\n/.cargo/local-pins.toml\n",
    )
    .unwrap();
    git(&f.consumer, &["commit", "-q", "-am", "ignore the patch"]);

    let done = f.cmd(&f.consumer, &["--reapply"]).assert().success();

    assert_eq!(stderr_of(&done), "");
    assert!(f.consumer.join(".cargo/config.toml").exists());
}

#[test]
fn test_reapply_patches_only_the_target_set() {
    let f = Fx::new();
    f.config("[local.\"*\"]\ndep = \"dep/main\"\n");

    f.cmd(&f.consumer, &["--reapply"]).assert().success();

    let patch = f.read(&f.consumer, ".cargo/local-pins.toml");
    assert!(patch.contains("dep ="), "{patch}");
    assert!(!patch.contains("other ="), "{patch}");
}

// ---- config add and the file ---------------------------------------------------

#[test]
fn test_config_add_writes_this_projects_entry_keyed_by_its_remote() {
    let f = Fx::new();
    fs::remove_file(f.config_path()).unwrap();

    f.cmd(&f.consumer, &["config", "add", "dep", "--pick", "dep/main"])
        .assert()
        .success();

    let text = fs::read_to_string(f.config_path()).unwrap();
    assert!(text.contains("schema_version = 1"), "{text}");
    assert!(
        text.contains(&format!("[local.\"{CONSUMER_KEY}\"]")),
        "{text}"
    );
    assert!(text.contains("dep = \"dep/main\""), "{text}");
}

#[test]
fn test_config_add_every_project_writes_the_star_entry() {
    let f = Fx::new();

    f.cmd(
        &f.consumer,
        &["config", "add", "dep", "--pick", "main", "--every-project"],
    )
    .assert()
    .success();

    let text = fs::read_to_string(f.config_path()).unwrap();
    assert!(text.contains("[local.\"*\"]"), "{text}");
    assert!(!text.contains(CONSUMER_KEY), "{text}");
}

#[test]
fn test_config_add_to_a_hand_commented_file_keeps_the_comments() {
    let f = Fx::new();
    let hand = format!(
        "# my config\nschema_version = 1\nsearch_paths = [\"{}\"]  # clones\n\n# family\n[local.\"*\"]\nother = \"other/main\"  # trunk\n",
        f.search().display()
    );
    fs::write(f.config_path(), &hand).unwrap();

    f.cmd(&f.consumer, &["config", "add", "dep", "--pick", "dep/main"])
        .assert()
        .success();

    let text = fs::read_to_string(f.config_path()).unwrap();
    for kept in [
        "# my config\n",
        "# clones\n",
        "# family\n",
        "other = \"other/main\"  # trunk\n",
    ] {
        assert!(text.contains(kept), "lost {kept:?}:\n{text}");
    }
    assert!(text.contains("dep = \"dep/main\""), "{text}");
}

#[test]
fn test_config_add_without_a_remote_needs_every_project() {
    let f = Fx::new();
    git(&f.consumer, &["remote", "remove", "origin"]);

    f.cmd(&f.consumer, &["config", "add", "dep", "--pick", "dep/main"])
        .assert()
        .code(48);

    f.cmd(
        &f.consumer,
        &[
            "config",
            "add",
            "dep",
            "--pick",
            "dep/main",
            "--every-project",
        ],
    )
    .assert()
    .success();
}

#[test]
fn test_the_file_before_versions_still_drives_the_search_path() {
    let f = Fx::new();
    fs::write(
        f.config_path(),
        format!("search_paths = [\"{}\"]\n", f.search().display()),
    )
    .unwrap();

    let out = f
        .cmd(&f.consumer, &["scan", "--format", "json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    assert!(String::from_utf8_lossy(&out).contains("dep/main"));
}

#[test]
fn test_a_bad_config_is_refused_by_code() {
    let f = Fx::new();
    fs::write(f.config_path(), "schema_version = 99\n").unwrap();

    f.cmd(&f.consumer, &["config", "show"]).assert().code(48);
}

// ---- transitive git dependencies -------------------------------------------------

/// consumer -> ay (declared) -> bee (git, only in ay's manifest, in the lock).
struct Transitive {
    f: Fx,
}

fn transitive() -> Transitive {
    let f = Fx::new();
    let t = f.tmp.path();
    let (_, bee_url, bee_rev) = upstream(&t.join("up/bee"), "bee");
    let ay = t.join("up/ay");
    common::repo(&ay, &[]);
    common::lib_crate(&ay, "ay");
    fs::write(
        ay.join("Cargo.toml"),
        format!(
            "[package]\nname = \"ay\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nbee = {{ git = \"{bee_url}\", rev = \"{bee_rev}\" }}\n"
        ),
    )
    .unwrap();
    git(&ay, &["add", "."]);
    git(&ay, &["commit", "-q", "-m", "init"]);
    let ay_rev = git(&ay, &["rev-parse", "HEAD"]);
    let ay_url = format!("file://{}", ay.display());
    let bee_main = clone(&bee_url, &f.search().join("bee/main"));
    git(
        &bee_main,
        &["worktree", "add", "-q", "-b", "feature-x", "../feature-x"],
    );
    clone(&ay_url, &f.search().join("ay/main"));
    fs::write(
        f.consumer.join("Cargo.toml"),
        format!(
            "[package]\nname = \"consumer\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nay = {{ git = \"{ay_url}\", rev = \"{ay_rev}\" }}\n"
        ),
    )
    .unwrap();
    f.cargo(&f.consumer, &["generate-lockfile"]);
    git(&f.consumer, &["add", "-A"]);
    git(&f.consumer, &["commit", "-q", "-m", "ay"]);
    Transitive { f }
}

#[test]
fn test_a_feature_branch_pairs_with_a_dependency_reached_only_transitively() {
    let Transitive { f } = transitive();
    f.config("[local.\"*\"]\nbee = \"bee/main\"\n");
    git(&f.consumer, &["checkout", "-q", "-b", "feature-x"]);

    let shown = f.show(&[]);

    let bee = row(&shown, "bee");
    assert_eq!(bee["rule"], "branch", "{shown}");
    assert_eq!(bee["checkout"]["label"], "bee/feature-x");
    f.cmd(&f.consumer, &["--reapply"]).assert().success();
    let patch = f.read(&f.consumer, ".cargo/local-pins.toml");
    assert!(patch.contains("bee ="), "{patch}");
}

#[test]
fn test_repin_leaves_a_transitive_dependency_to_the_manifest_that_pins_it() {
    let Transitive { f } = transitive();
    f.config("[local.\"*\"]\nbee = \"bee/main\"\nay = \"ay/main\"\n");
    let manifest_before = f.read(&f.consumer, "Cargo.toml");
    f.advance("bee", "bee/main");

    f.cmd(&f.consumer, &["repin"]).assert().success();

    assert_eq!(f.read(&f.consumer, "Cargo.toml"), manifest_before);
    let named = f
        .cmd(&f.consumer, &["--format", "text", "repin", "bee"])
        .assert()
        .code(48);
    assert!(stderr_of(&named).contains("bee"), "{}", stderr_of(&named));
}

#[test]
fn test_unpushed_local_commit_helper_is_in_scope() {
    // Keeps `local_commit` imported for the fixtures this file shares.
    let f = Fx::new();
    let head = local_commit(&f.checkout("dep/main"));
    assert_eq!(head.len(), 40);
    let _ = (f.other_url.len(), f.dep_first.len());
}

// ---- where checkouts are searched for -------------------------------------------

#[test]
fn test_show_reports_an_explicit_root_as_the_search() {
    let f = Fx::new();

    let shown = f.show(&[]);

    assert_eq!(shown["search"]["mode"], "explicit", "{shown}");
    let roots = shown["search"]["roots"].as_array().unwrap();
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0], f.search().to_str().unwrap());
}

#[test]
fn test_without_a_root_show_reports_a_walk_up_from_the_workspace_and_finds_siblings() {
    let f = Fx::new();
    // No `search_paths`: the walk starts at the consumer's workspace root.
    // This temp dir is outside the real home, so the walk is bounded by the
    // start itself and finds only what is under it.
    fs::write(
        f.config_path(),
        "schema_version = 1\n[local.\"*\"]\ndep = \"dep\"\n",
    )
    .unwrap();
    let inside = clone(&f.dep_url, &f.consumer.join("vendor/dep"));
    git(&inside, &["checkout", "-q", "-b", "inner"]);

    let shown = f.show(&[]);

    assert_eq!(shown["search"]["mode"], "walk-up", "{shown}");
    assert_eq!(shown["search"]["from"], f.consumer.to_str().unwrap());
    assert_eq!(shown["search"]["to"], f.consumer.to_str().unwrap());
    let dep = row(&shown, "dep");
    assert_eq!(dep["checkout"]["label"], "vendor/dep", "{shown}");
    assert_eq!(dep["candidates"].as_array().unwrap().len(), 1, "{shown}");
    assert_eq!(shown["search"]["reached"], f.consumer.to_str().unwrap());
    assert_eq!(shown["search"]["complete"], true);
    assert!(
        shown["search"]["note"]
            .as_str()
            .unwrap()
            .contains("not seen"),
        "the trade-off is stated: {shown}"
    );
}

#[test]
fn test_config_show_text_states_the_walk_up_trade_off() {
    let f = Fx::new();
    fs::write(
        f.config_path(),
        "schema_version = 1\n[local.\"*\"]\ndep = \"dep\"\n",
    )
    .unwrap();
    clone(&f.dep_url, &f.consumer.join("vendor/dep"));

    let out = f
        .cmd(&f.consumer, &["config", "show", "--format", "text"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let text = String::from_utf8(out).unwrap();
    assert!(
        text.contains("walk up from") && text.contains("not seen"),
        "{text}"
    );
}

#[test]
fn test_an_explicit_root_reports_no_walk_and_no_trade_off() {
    let f = Fx::new();

    let shown = f.show(&[]);

    assert!(shown["search"]["reached"].is_null(), "{shown}");
    assert!(shown["search"]["note"].is_null(), "{shown}");
}

#[test]
fn test_hooks_still_work_with_no_root_set() {
    let f = Fx::new();
    fs::write(
        f.config_path(),
        "schema_version = 1\n[local.\"*\"]\ndep = \"dep\"\n",
    )
    .unwrap();
    clone(&f.dep_url, &f.consumer.join("vendor/dep"));

    let done = f.cmd(&f.consumer, &["--reapply"]).assert().success();

    let err = stderr_of(&done);
    assert!(!err.contains("unset"), "no `unset` line: {err}");
    assert_eq!(err.lines().count(), 1, "only the tracked-edit line: {err}");
    assert!(f.consumer.join(".cargo/local-pins.toml").exists());
}

#[test]
fn test_an_explicit_root_overrides_the_walk_up() {
    let f = Fx::new();
    // A checkout beside the consumer, which a walk would find; the explicit
    // root names only `search/`, so it is never looked at.
    clone(&f.dep_url, &f.consumer.join("vendor/dep"));

    let shown = f.show(&[]);

    assert_eq!(shown["search"]["mode"], "explicit");
    f.config("[local.\"*\"]\ndep = \"dep\"\n");
    let shown = f.show(&[]);
    let candidates = row(&shown, "dep")["candidates"].as_array().unwrap().clone();
    assert!(
        candidates
            .iter()
            .all(|c| !c.as_str().unwrap().contains("vendor")),
        "{shown}"
    );
}

#[test]
fn test_config_search_path_add_sets_the_root_and_keeps_the_file() {
    let f = Fx::new();
    fs::write(
        f.config_path(),
        "# mine\nschema_version = 1\n[local.\"*\"]\ndep = \"dep\"  # trunk\n",
    )
    .unwrap();

    f.cmd(
        &f.consumer,
        &["config", "search-path", "add", "~/workspace"],
    )
    .assert()
    .success();
    f.cmd(&f.consumer, &["config", "search-path", "add", "rel/dir"])
        .assert()
        .success();

    let text = fs::read_to_string(f.config_path()).unwrap();
    assert!(
        text.contains("# mine\n") && text.contains("# trunk"),
        "{text}"
    );
    assert!(text.contains("~/workspace"), "{text}");
    let absolute = f.consumer.join("rel/dir");
    assert!(text.contains(absolute.to_str().unwrap()), "{text}");
}

// ---- the family's envelope, for every JSON answer -------------------------------

/// A command's stdout as the one envelope document.
fn envelope(f: &Fx, dir: &Path, args: &[&str]) -> Value {
    let mut all = vec!["--format", "json"];
    all.extend_from_slice(args);
    let out = f.cmd(dir, &all).assert().get_output().clone();
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("not json ({e}): {}", String::from_utf8_lossy(&out.stdout)))
}

fn assert_envelope(v: &Value, type_name: &str) {
    assert_eq!(v["tidemark"], 1, "{v}");
    assert_eq!(v["source"], "local-pins", "{v}");
    assert_eq!(v["type"], type_name, "{v}");
    assert!(!v["value"].is_null(), "{v}");
    assert_eq!(v["notes"], serde_json::json!([]), "{v}");
    assert!(v["error"].is_null(), "{v}");
}

#[test]
fn test_every_json_answer_is_an_envelope_naming_its_type() {
    let f = Fx::new();
    f.config("[local.\"*\"]\ndep = \"dep/main\"\n");

    let scan = envelope(&f, &f.consumer, &["scan"]);
    assert_envelope(&scan, "local-pins.cli.v1.Scan");
    assert!(scan["value"].as_array().unwrap().len() >= 2, "{scan}");

    let show = envelope(&f, &f.consumer, &["config", "show"]);
    assert_envelope(&show, "local-pins.cli.v1.ConfigShow");
    assert_eq!(show["value"]["dependencies"][0]["name"], "dep");

    let apply = envelope(&f, &f.consumer, &["--dry-run"]);
    assert_envelope(&apply, "local-pins.cli.v1.Apply");
    assert_eq!(apply["value"]["dry_run"], true);

    let repin = envelope(&f, &f.consumer, &["repin", "--dry-run"]);
    assert_envelope(&repin, "local-pins.cli.v1.Repin");
    assert!(repin["value"]["repinned"].is_array(), "{repin}");

    let check = envelope(&f, &f.consumer, &["check"]);
    assert_envelope(&check, "local-pins.cli.v1.Check");
    assert_eq!(check["value"]["ok"], true);

    let clear = envelope(&f, &f.consumer, &["clear"]);
    assert_envelope(&clear, "local-pins.cli.v1.Clear");

    let version = envelope(&f, &f.consumer, &["version"]);
    assert_envelope(&version, "local-pins.cli.v1.Version");
    assert_eq!(version["value"]["name"], "local-pins");

    let added = envelope(&f, &f.consumer, &["config", "add", "other", "--pick", "o"]);
    assert_envelope(&added, "local-pins.cli.v1.ConfigWritten");
    assert_eq!(added["value"]["dep"], "other");

    let root = envelope(&f, &f.consumer, &["config", "search-path", "add", "~/w"]);
    assert_envelope(&root, "local-pins.cli.v1.ConfigWritten");
    assert_eq!(root["value"]["label"], "~/w");
}

#[test]
fn test_an_answer_and_a_failure_share_the_envelope_shape() {
    let f = Fx::new();
    fs::write(f.config_path(), "schema_version = 99\n").unwrap();

    let failed = envelope(&f, &f.consumer, &["config", "show"]);

    assert_eq!(failed["tidemark"], 1);
    assert_eq!(failed["source"], "local-pins");
    assert!(
        failed["type"].is_null() && failed["value"].is_null(),
        "{failed}"
    );
    assert_eq!(failed["error"]["code"], "local-pins-bad-config");
}

#[test]
fn test_repin_says_the_unpushed_head_as_an_envelope_note() {
    let f = Fx::new();
    f.config("[local.\"*\"]\ndep = \"dep/main\"\n");
    local_commit(&f.checkout("dep/main"));

    let repin = envelope(&f, &f.consumer, &["repin"]);

    assert_eq!(repin["type"], "local-pins.cli.v1.Repin");
    let notes = repin["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1, "{repin}");
    assert_eq!(notes[0]["code"], "local-pins-unpushed-head");
    assert!(repin["value"].get("warnings").is_none(), "{repin}");
}

#[test]
fn test_the_companion_program_answers_in_the_same_envelope() {
    let f = Fx::new();

    let out = Command::cargo_bin("ctxloom-companion-local-pins")
        .unwrap()
        .args(["version", "--format", "json"])
        .current_dir(&f.consumer)
        .env("XDG_CONFIG_HOME", f.tmp.path().join("xdg"))
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let v: Value = serde_json::from_slice(&out).unwrap();
    assert_envelope(&v, "local-pins.cli.v1.Version");
}
