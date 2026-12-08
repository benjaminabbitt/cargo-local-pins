//! `cargo local-pins repin`: the real binary against real git repos.
//!
//! Each test builds, in a temp dir:
//!   upstream/        a committed repo holding crate `dep`
//!   search/dev/dep   a clone of it, the checkout repin pins to
//!   consumer/        a committed crate pinning upstream's first commit, with a lock

mod common;

use assert_cmd::Command;
use common::{clone, consumer, git, local_commit, upstream};
use local_pins::errmsg;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

struct Fx {
    tmp: TempDir,
    url: String,
    first: String,
    upstream: PathBuf,
    checkout: PathBuf,
    consumer: PathBuf,
}

impl Fx {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let (up, url, first) = upstream(&tmp.path().join("upstream"), "dep");
        let checkout = clone(&url, &tmp.path().join("search/dev/dep"));
        let consumer = consumer(&tmp.path().join("consumer"), "dep", &url, &first);
        let f = Fx {
            tmp,
            url,
            first,
            upstream: up,
            checkout,
            consumer,
        };
        fs::write(f.consumer.join(".gitignore"), "target\n").unwrap();
        // The home config: `dep` is developed locally, in every project.
        let config = f.tmp.path().join("xdg/local-pins/config.toml");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(
            &config,
            "schema_version = 1\n\n[local.\"*\"]\ndep = \"dep\"\n",
        )
        .unwrap();
        f.cargo(&["generate-lockfile"]);
        git(&f.consumer, &["add", "-A"]);
        git(&f.consumer, &["commit", "-q", "-m", "consumer"]);
        f
    }

    fn cargo(&self, args: &[&str]) {
        let out = std::process::Command::new(std::env::var("CARGO").unwrap_or("cargo".into()))
            .args(args)
            .current_dir(&self.consumer)
            .env("CARGO_HOME", self.tmp.path().join("cargo-home"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "cargo {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A new commit upstream, fast-forwarded into the checkout: pushed.
    fn advance_pushed(&self) -> String {
        let before = git(&self.upstream, &["rev-parse", "HEAD"]);
        fs::write(
            self.upstream.join("NEWS"),
            format!("pushed after {before}\n"),
        )
        .unwrap();
        git(&self.upstream, &["add", "NEWS"]);
        git(&self.upstream, &["commit", "-q", "-m", "news"]);
        git(&self.checkout, &["pull", "-q", "--ff-only"]);
        git(&self.checkout, &["rev-parse", "HEAD"])
    }

    /// A new commit only the checkout has: unpushed.
    fn advance_unpushed(&self) -> String {
        local_commit(&self.checkout)
    }

    fn search(&self) -> PathBuf {
        self.tmp.path().join("search")
    }

    fn cmd_in(&self, dir: &Path, args: &[&str]) -> Command {
        let mut cmd = Command::cargo_bin("cargo-local-pins").unwrap();
        cmd.args(["local-pins", "--format", "text"])
            .args(args)
            .current_dir(dir)
            .env("XDG_CONFIG_HOME", self.tmp.path().join("xdg"))
            .env("CARGO_HOME", self.tmp.path().join("cargo-home"))
            .env_remove("RUST_LOG");
        cmd
    }

    /// `cargo local-pins repin <args> --search-path search/` in the consumer.
    fn repin(&self, args: &[&str]) -> assert_cmd::assert::Assert {
        let search = self.search();
        let mut all = vec!["repin"];
        all.extend_from_slice(args);
        all.extend(["--search-path", search.to_str().unwrap()]);
        self.cmd_in(&self.consumer, &all).assert()
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.consumer.join(rel)).unwrap()
    }
}

fn stderr_of(a: assert_cmd::assert::Assert) -> String {
    String::from_utf8(a.get_output().stderr.clone()).unwrap()
}

// ---- moving the pins ---------------------------------------------------------

#[test]
fn test_repin_moves_the_manifest_rev_and_the_lock_to_the_checkouts_head() {
    let f = Fx::new();
    let head = f.advance_pushed();
    assert!(f.read("Cargo.toml").contains(&f.first));

    f.repin(&[]).success();

    let manifest = f.read("Cargo.toml");
    assert!(manifest.contains(&head), "{manifest}");
    assert!(!manifest.contains(&f.first), "{manifest}");
    let lock = f.read("Cargo.lock");
    assert!(lock.contains(&format!("#{head}")), "{lock}");
    assert!(!lock.contains(&f.first), "{lock}");
}

#[test]
fn test_repin_moves_every_manifest_of_the_workspace_that_pins_it() {
    let f = Fx::new();
    let c = &f.consumer;
    fs::create_dir_all(c.join("member/src")).unwrap();
    fs::write(c.join("member/src/lib.rs"), "").unwrap();
    fs::write(
        c.join("member/Cargo.toml"),
        format!(
            "[package]\nname = \"member\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
             [dependencies]\ndep = {{ git = \"{}\", rev = \"{}\" }}\n",
            f.url, f.first
        ),
    )
    .unwrap();
    let root = f.read("Cargo.toml");
    fs::write(
        c.join("Cargo.toml"),
        format!("[workspace]\nmembers = [\"member\"]\n\n{root}"),
    )
    .unwrap();
    f.cargo(&["generate-lockfile"]);
    let head = f.advance_pushed();

    f.repin(&[]).success();

    for manifest in ["Cargo.toml", "member/Cargo.toml"] {
        let text = f.read(manifest);
        assert!(
            text.contains(&head) && !text.contains(&f.first),
            "{manifest}: {text}"
        );
    }
    assert!(!f.read("Cargo.lock").contains(&f.first));
}

#[test]
fn test_repin_when_already_at_head_changes_nothing() {
    let f = Fx::new();
    let before = (f.read("Cargo.toml"), f.read("Cargo.lock"));

    f.repin(&[])
        .success()
        .stdout(predicates::str::contains("up to date"));

    assert_eq!(before, (f.read("Cargo.toml"), f.read("Cargo.lock")));
}

#[test]
fn test_repin_dry_run_writes_nothing() {
    let f = Fx::new();
    let head = f.advance_pushed();
    let before = (f.read("Cargo.toml"), f.read("Cargo.lock"));

    f.repin(&["--dry-run"])
        .success()
        .stdout(predicates::str::contains(&head[..8]));

    assert_eq!(before, (f.read("Cargo.toml"), f.read("Cargo.lock")));
}

#[test]
fn test_repin_leaves_a_dependency_with_no_checkout_alone() {
    let f = Fx::new();
    fs::remove_dir_all(f.checkout.parent().unwrap()).unwrap();
    f.advance_pushed_upstream_only();

    f.repin(&[])
        .success()
        .stdout(predicates::str::contains("no local checkout"));

    assert!(f.read("Cargo.toml").contains(&f.first));
}

impl Fx {
    fn advance_pushed_upstream_only(&self) {
        fs::write(self.upstream.join("NEWS"), "x\n").unwrap();
        git(&self.upstream, &["add", "NEWS"]);
        git(&self.upstream, &["commit", "-q", "-m", "news"]);
    }
}

#[test]
fn test_repin_names_filter_like_apply_and_unknown_names_are_refused() {
    let f = Fx::new();
    let head = f.advance_pushed();

    let stderr = stderr_of(f.repin(&["nonesuch"]).code(48));
    assert!(stderr.contains(errmsg::UNKNOWN_SELECTION), "{stderr}");
    assert!(f.read("Cargo.toml").contains(&f.first));

    f.repin(&["upstream"]).success();
    assert!(f.read("Cargo.toml").contains(&head));
}

// ---- refused checkouts -------------------------------------------------------

#[test]
fn test_repin_refuses_a_dirty_checkout_by_code_and_writes_nothing() {
    let f = Fx::new();
    f.advance_pushed();
    fs::write(f.checkout.join("src/lib.rs"), "pub fn changed() {}\n").unwrap();
    let before = (f.read("Cargo.toml"), f.read("Cargo.lock"));

    let stderr = stderr_of(f.repin(&[]).code(48));

    assert!(
        stderr.contains("local-pins-dirty-checkout") || stderr.contains(errmsg::DIRTY_CHECKOUT),
        "{stderr}"
    );
    assert_eq!(before, (f.read("Cargo.toml"), f.read("Cargo.lock")));
}

#[test]
fn test_repin_refuses_a_detached_checkout_by_code() {
    let f = Fx::new();
    f.advance_pushed();
    git(&f.checkout, &["checkout", "-q", "--detach"]);

    let stderr = stderr_of(f.repin(&[]).code(48));

    assert!(stderr.contains(errmsg::DETACHED_CHECKOUT), "{stderr}");
    assert!(f.read("Cargo.toml").contains(&f.first));
}

#[test]
fn test_repin_refuses_a_checkout_diverged_from_its_remote_by_code() {
    let f = Fx::new();
    f.advance_pushed_upstream_only();
    f.advance_unpushed();
    git(&f.checkout, &["fetch", "-q", "origin"]);

    let stderr = stderr_of(f.repin(&[]).code(48));

    assert!(stderr.contains(errmsg::DIVERGED_CHECKOUT), "{stderr}");
    assert!(f.read("Cargo.toml").contains(&f.first));
}

// ---- an unpushed head --------------------------------------------------------

#[test]
fn test_repin_pins_an_unpushed_head_and_warns_naming_the_repo_and_rev() {
    let f = Fx::new();
    let head = f.advance_unpushed();

    let stderr = stderr_of(f.repin(&[]).success());

    assert!(stderr.contains(errmsg::UNPUSHED_HEAD), "{stderr}");
    assert!(
        stderr.contains("upstream") && stderr.contains(&head),
        "{stderr}"
    );
    assert!(f.read("Cargo.toml").contains(&head));
    assert!(
        f.read("Cargo.lock").contains(&format!("#{head}")),
        "the lock resolves from the local checkout:\n{}",
        f.read("Cargo.lock")
    );
}

#[test]
fn test_repin_json_names_the_warning_code() {
    let f = Fx::new();
    f.advance_unpushed();
    let search = f.search();

    let out = f
        .cmd_in(
            &f.consumer,
            &[
                "repin",
                "--search-path",
                search.to_str().unwrap(),
                "--format",
                "json",
            ],
        )
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["notes"][0]["code"], "local-pins-unpushed-head", "{v}");
    assert!(v["value"].get("warnings").is_none(), "{v}");
}

// ---- a repository left at two revs ---------------------------------------------

impl Fx {
    /// The consumer also depends on `mid`, a repository that pins `dep` at
    /// the first rev itself: after a repin of `dep` the lock holds it twice.
    /// Returns `mid`'s URL.
    fn with_mid(&self) -> String {
        let (mid_dir, mid_url, _) = upstream(&self.tmp.path().join("mid-upstream"), "mid");
        let manifest = fs::read_to_string(mid_dir.join("Cargo.toml")).unwrap();
        fs::write(
            mid_dir.join("Cargo.toml"),
            format!(
                "{manifest}dep = {{ git = \"{}\", rev = \"{}\" }}\n",
                self.url, self.first
            ),
        )
        .unwrap();
        git(&mid_dir, &["commit", "-q", "-am", "mid pins dep"]);
        let mid_rev = git(&mid_dir, &["rev-parse", "HEAD"]);
        let manifest = self.read("Cargo.toml");
        fs::write(
            self.consumer.join("Cargo.toml"),
            format!("{manifest}mid = {{ git = \"{mid_url}\", rev = \"{mid_rev}\" }}\n"),
        )
        .unwrap();
        self.cargo(&["generate-lockfile"]);
        git(&self.consumer, &["add", "-A"]);
        git(&self.consumer, &["commit", "-q", "-m", "mid"]);
        mid_url
    }
}

#[test]
fn test_repin_moves_a_lock_that_already_holds_two_revs_of_the_repository() {
    let f = Fx::new();
    // `mid` pins `dep` at a second rev, so the lock holds `dep` twice before
    // the repin: a bare `-p dep` is ambiguous to cargo.
    let second = f.advance_pushed();
    let (mid_dir, mid_url, _) = upstream(&f.tmp.path().join("mid-upstream"), "mid");
    let manifest = fs::read_to_string(mid_dir.join("Cargo.toml")).unwrap();
    fs::write(
        mid_dir.join("Cargo.toml"),
        format!(
            "{manifest}dep = {{ git = \"{}\", rev = \"{second}\" }}\n",
            f.url
        ),
    )
    .unwrap();
    git(&mid_dir, &["commit", "-q", "-am", "mid pins dep"]);
    let mid_rev = git(&mid_dir, &["rev-parse", "HEAD"]);
    let manifest = f.read("Cargo.toml");
    fs::write(
        f.consumer.join("Cargo.toml"),
        format!("{manifest}mid = {{ git = \"{mid_url}\", rev = \"{mid_rev}\" }}\n"),
    )
    .unwrap();
    f.cargo(&["generate-lockfile"]);
    git(&f.consumer, &["add", "-A"]);
    git(&f.consumer, &["commit", "-q", "-m", "mid"]);
    let lock = f.read("Cargo.lock");
    assert!(lock.contains(&format!("#{}", f.first)) && lock.contains(&format!("#{second}")));
    let third = f.advance_pushed();

    let stderr = stderr_of(f.repin(&[]).success());

    assert!(f.read("Cargo.toml").contains(&third), "{stderr}");
    let lock = f.read("Cargo.lock");
    assert!(lock.contains(&format!("#{third}")), "{lock}");
    assert!(!lock.contains(&format!("#{}", f.first)), "{lock}");
    assert!(lock.contains(&format!("#{second}")), "{lock}");
}

#[test]
fn test_repin_refuses_to_move_a_repo_a_dependency_still_pins_at_the_old_rev() {
    let f = Fx::new();
    f.with_mid();
    let head = f.advance_pushed();
    let before = (f.read("Cargo.toml"), f.read("Cargo.lock"));

    let stderr = stderr_of(f.repin(&[]).code(48));

    assert!(stderr.contains(errmsg::REPIN_WOULD_SPLIT), "{stderr}");
    for part in ["upstream", &head, &f.first, "mid 0.1.0 (mid-upstream)"] {
        assert!(stderr.contains(part), "{part}: {stderr}");
    }
    assert_eq!(before, (f.read("Cargo.toml"), f.read("Cargo.lock")));
}

#[test]
fn test_repin_stage_leaves_the_pins_and_says_why_in_one_stderr_line_and_exits_zero() {
    let f = Fx::new();
    f.with_mid();
    f.advance_pushed();
    let before = (f.read("Cargo.toml"), f.read("Cargo.lock"));

    let stderr = stderr_of(f.repin(&["--stage"]).success());

    assert!(stderr.contains(errmsg::REPIN_WOULD_SPLIT), "{stderr}");
    assert!(stderr.contains("mid 0.1.0 (mid-upstream)"), "{stderr}");
    assert_eq!(stderr.trim_end().lines().count(), 1, "{stderr}");
    assert_eq!(before, (f.read("Cargo.toml"), f.read("Cargo.lock")));
    assert!(f.staged().is_empty());
}

// ---- a checkout behind the pin ----------------------------------------------

impl Fx {
    /// The consumer pinned at a pushed commit its checkout then falls behind:
    /// the checkout is reset to the first commit, an ancestor of the pin.
    /// Returns the pin.
    fn pin_ahead_of_checkout(&self) -> String {
        let pin = self.advance_pushed();
        let manifest = self.read("Cargo.toml").replace(&self.first, &pin);
        fs::write(self.consumer.join("Cargo.toml"), manifest).unwrap();
        self.cargo(&["generate-lockfile"]);
        git(&self.consumer, &["add", "-A"]);
        git(&self.consumer, &["commit", "-q", "-m", "pin the newer rev"]);
        git(&self.checkout, &["reset", "-q", "--hard", &self.first]);
        pin
    }
}

#[test]
fn test_repin_refuses_to_move_a_pin_back_to_a_checkout_behind_it() {
    let f = Fx::new();
    let pin = f.pin_ahead_of_checkout();
    let before = (f.read("Cargo.toml"), f.read("Cargo.lock"));

    let stderr = stderr_of(f.repin(&[]).code(48));

    assert!(stderr.contains(errmsg::REPIN_BEHIND_PIN), "{stderr}");
    let at = f.checkout.display().to_string();
    for part in ["upstream", &pin, &f.first, &at, "fast-forward"] {
        assert!(stderr.contains(part), "{part}: {stderr}");
    }
    assert_eq!(before, (f.read("Cargo.toml"), f.read("Cargo.lock")));
}

#[test]
fn test_repin_stage_leaves_a_pin_its_checkout_is_behind_and_says_so_in_one_line() {
    let f = Fx::new();
    let pin = f.pin_ahead_of_checkout();
    let before = (f.read("Cargo.toml"), f.read("Cargo.lock"));

    let stderr = stderr_of(f.repin(&["--stage"]).success());

    assert!(stderr.contains(errmsg::REPIN_BEHIND_PIN), "{stderr}");
    assert!(stderr.contains(&pin), "{stderr}");
    assert_eq!(stderr.trim_end().lines().count(), 1, "{stderr}");
    assert_eq!(before, (f.read("Cargo.toml"), f.read("Cargo.lock")));
    assert!(f.staged().is_empty());
}

#[test]
fn test_repin_names_the_behind_pin_refusal_in_the_json_envelope() {
    let f = Fx::new();
    f.pin_ahead_of_checkout();
    let search = f.search();

    let out = f
        .cmd_in(
            &f.consumer,
            &[
                "repin",
                "--search-path",
                search.to_str().unwrap(),
                "--format",
                "json",
            ],
        )
        .assert()
        .code(48);

    let v: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("a json envelope");
    assert_eq!(v["error"]["code"], "local-pins-repin-behind-pin", "{v}");
}

#[test]
fn test_repin_still_moves_a_pin_to_a_checkout_that_diverged_from_it() {
    let f = Fx::new();
    // The pin is a pushed commit on a side branch; the checkout's HEAD is a
    // pushed commit on main: neither is an ancestor of the other.
    git(&f.upstream, &["checkout", "-q", "-b", "side"]);
    fs::write(f.upstream.join("SIDE"), "side\n").unwrap();
    git(&f.upstream, &["add", "SIDE"]);
    git(&f.upstream, &["commit", "-q", "-m", "side"]);
    let pin = git(&f.upstream, &["rev-parse", "HEAD"]);
    git(&f.upstream, &["checkout", "-q", "-"]);
    let head = f.advance_pushed();
    git(&f.checkout, &["fetch", "-q", "origin", "side"]);
    let manifest = f.read("Cargo.toml").replace(&f.first, &pin);
    fs::write(f.consumer.join("Cargo.toml"), manifest).unwrap();
    f.cargo(&["generate-lockfile"]);

    f.repin(&[]).success();

    let manifest = f.read("Cargo.toml");
    assert!(manifest.contains(&head), "{manifest}");
}

#[test]
fn test_repin_names_the_refusal_in_the_json_envelope() {
    let f = Fx::new();
    f.with_mid();
    f.advance_pushed();
    let search = f.search();

    let out = f
        .cmd_in(
            &f.consumer,
            &[
                "repin",
                "--search-path",
                search.to_str().unwrap(),
                "--format",
                "json",
            ],
        )
        .assert()
        .code(48)
        .get_output()
        .stdout
        .clone();

    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["error"]["code"], "local-pins-repin-would-split", "{v}");
}

#[test]
fn test_repin_does_not_warn_when_the_lock_holds_one_rev() {
    let f = Fx::new();
    f.advance_pushed();

    let stderr = stderr_of(f.repin(&[]).success());

    assert!(!stderr.contains(errmsg::REPIN_WOULD_SPLIT), "{stderr}");
}

#[test]
fn test_repin_dry_run_cannot_know_the_lock_and_does_not_warn() {
    let f = Fx::new();
    f.with_mid();
    f.advance_pushed();

    let stderr = stderr_of(f.repin(&["--dry-run"]).success());

    assert!(!stderr.contains(errmsg::REPIN_WOULD_SPLIT), "{stderr}");
}

// ---- several checkouts -------------------------------------------------------

#[test]
fn test_repin_ambiguity_off_a_terminal_is_refused_and_pick_chooses() {
    let f = Fx::new();
    clone(&f.url, &f.tmp.path().join("search/wt/dep"));
    let head = f.advance_pushed();

    let stderr = stderr_of(f.repin(&[]).code(48));
    assert!(stderr.contains(errmsg::AMBIGUOUS_CHECKOUT), "{stderr}");

    f.repin(&["--pick", "dev/dep"]).success();
    assert!(f.read("Cargo.toml").contains(&head));
}

// ---- --stage -----------------------------------------------------------------

impl Fx {
    fn staged(&self) -> Vec<String> {
        git(&self.consumer, &["diff", "--cached", "--name-only"])
            .lines()
            .map(str::to_string)
            .collect()
    }
}

#[test]
fn test_repin_stage_adds_exactly_the_files_it_changed() {
    let f = Fx::new();
    f.advance_pushed();
    fs::write(f.consumer.join("src/main.rs"), "fn main() { /* wip */ }\n").unwrap();
    fs::write(f.consumer.join("notes.txt"), "untracked\n").unwrap();

    f.repin(&["--stage"]).success();

    assert_eq!(f.staged(), ["Cargo.lock", "Cargo.toml"]);
    let unstaged = git(&f.consumer, &["diff", "--name-only"]);
    assert_eq!(unstaged, "src/main.rs", "the unrelated edit stays unstaged");
}

#[test]
fn test_repin_without_stage_stages_nothing() {
    let f = Fx::new();
    f.advance_pushed();

    f.repin(&[]).success();

    assert!(f.staged().is_empty());
}

#[test]
fn test_repin_stage_when_up_to_date_stages_nothing() {
    let f = Fx::new();

    f.repin(&["--stage"]).success();

    assert!(f.staged().is_empty());
}

// A commit must not repin unnoticed: the hook form names each move.
#[test]
fn test_repin_stage_that_moves_a_pin_says_so_in_one_stderr_line_naming_the_dependency_and_both_revs()
 {
    let f = Fx::new();
    let head = f.advance_pushed();

    let stderr = stderr_of(f.repin(&["--stage"]).success());

    assert_eq!(stderr.trim_end().lines().count(), 1, "{stderr}");
    assert!(stderr.contains("dep"), "{stderr}");
    assert!(stderr.contains(&f.first[..8]), "old rev: {stderr}");
    assert!(stderr.contains(&head[..8]), "new rev: {stderr}");
}

#[test]
fn test_repin_stage_that_moves_nothing_says_nothing_on_stderr() {
    let f = Fx::new();

    let stderr = stderr_of(f.repin(&["--stage"]).success());

    assert_eq!(stderr, "");
}

// The hook's own case: git gives the hook no terminal, so the format is json
// (the report on stdout), and the move must still be said on stderr.
#[test]
fn test_repin_stage_off_a_terminal_still_says_the_move_on_stderr() {
    let f = Fx::new();
    let head = f.advance_pushed();
    let search = f.search();

    let out = Command::cargo_bin("cargo-local-pins")
        .unwrap()
        .args(["local-pins", "repin", "--stage", "--search-path"])
        .arg(&search)
        .current_dir(&f.consumer)
        .env("XDG_CONFIG_HOME", f.tmp.path().join("xdg"))
        .env("CARGO_HOME", f.tmp.path().join("cargo-home"))
        .env_remove("RUST_LOG")
        .assert()
        .success();
    let stderr = stderr_of(out);

    assert_eq!(stderr.trim_end().lines().count(), 1, "{stderr}");
    assert!(stderr.contains(&f.first[..8]), "old rev: {stderr}");
    assert!(stderr.contains(&head[..8]), "new rev: {stderr}");
}

#[test]
fn test_repin_stage_skips_an_untracked_lock_and_stages_the_manifest() {
    let f = Fx::new();
    git(&f.consumer, &["rm", "-q", "--cached", "Cargo.lock"]);
    git(&f.consumer, &["commit", "-q", "-m", "untrack the lock"]);
    fs::write(f.consumer.join(".gitignore"), "target\nCargo.lock\n").unwrap();
    git(&f.consumer, &["add", ".gitignore"]);
    git(&f.consumer, &["commit", "-q", "-m", "ignore the lock"]);
    f.advance_pushed();

    f.repin(&["--stage"]).success();

    assert_eq!(f.staged(), ["Cargo.toml"]);
}

// ---- with local pins applied -------------------------------------------------

impl Fx {
    /// `cargo local-pins --yes` in the consumer: patch it to the checkout.
    fn apply(&self) {
        let search = self.search();
        self.cmd_in(
            &self.consumer,
            &["--yes", "--search-path", search.to_str().unwrap()],
        )
        .assert()
        .success();
    }

    fn patch_file(&self) -> PathBuf {
        self.consumer.join(".cargo/local-pins.toml")
    }

    /// Where apply keeps the lock from before the patch.
    fn saved_lock(&self) -> PathBuf {
        self.consumer.join(".git/local-pins/Cargo.lock")
    }

    fn staged_lock(&self) -> String {
        git(&self.consumer, &["show", ":Cargo.lock"])
    }

    fn lock_source_of_dep_is_git(&self) -> bool {
        let lock = self.read("Cargo.lock");
        let entry = lock
            .split("[[package]]")
            .find(|p| p.contains("name = \"dep\""))
            .unwrap();
        entry.contains("source = \"git+")
    }
}

#[test]
fn test_repin_with_local_pins_applied_commits_an_unpatched_lock_at_the_new_rev() {
    let f = Fx::new();
    f.apply();
    assert!(!f.lock_source_of_dep_is_git(), "apply patched the lock");
    let head = f.advance_pushed();

    f.repin(&["--stage"]).success();

    let staged = f.staged_lock();
    assert!(staged.contains(&format!("#{head}")), "{staged}");
    assert!(staged.contains("source = \"git+"), "unpatched: {staged}");
    assert_eq!(
        f.read("Cargo.lock").trim_end(),
        staged,
        "the working lock is the staged one"
    );
    assert!(f.patch_file().exists(), "the patch stays applied");
    f.cmd_in(&f.consumer, &["check"]).assert().success();
}

#[test]
fn test_repin_with_local_pins_applied_refreshes_the_saved_lock_for_clear() {
    let f = Fx::new();
    f.apply();
    let head = f.advance_unpushed();

    f.repin(&[]).success();

    let saved = fs::read_to_string(f.saved_lock()).unwrap();
    assert_eq!(
        saved,
        f.read("Cargo.lock"),
        "the saved lock is the new unpatched lock"
    );
    assert!(saved.contains(&format!("#{head}")), "{saved}");
    f.cmd_in(&f.consumer, &["clear"]).assert().success();
    assert!(
        f.read("Cargo.lock").contains(&format!("#{head}")),
        "clear restores a lock that matches the manifest"
    );
    assert!(f.read("Cargo.toml").contains(&head));
}

#[test]
fn test_apply_after_repin_patches_the_lock_again_and_the_staged_lock_stays_unpatched() {
    let f = Fx::new();
    f.apply();
    f.advance_pushed();
    f.repin(&["--stage"]).success();

    f.apply();

    assert!(!f.lock_source_of_dep_is_git(), "re-patched");
    assert!(f.staged_lock().contains("source = \"git+"));
}

impl Fx {
    /// A path dependency `extra` added to the consumer's manifest.
    fn add_path_dep(&self) {
        common::lib_crate(&self.consumer.join("extra"), "extra");
        let manifest = self.read("Cargo.toml");
        fs::write(
            self.consumer.join("Cargo.toml"),
            format!("{manifest}extra = {{ path = \"extra\" }}\n"),
        )
        .unwrap();
    }

    fn remove_path_dep(&self) {
        let manifest = self.read("Cargo.toml");
        let kept: String = manifest
            .lines()
            .filter(|l| !l.starts_with("extra"))
            .map(|l| format!("{l}\n"))
            .collect();
        fs::write(self.consumer.join("Cargo.toml"), kept).unwrap();
    }
}

#[test]
fn test_repin_stage_with_a_dependency_added_while_patched_stages_a_lock_that_has_it() {
    let f = Fx::new();
    f.apply();
    f.add_path_dep();

    f.repin(&["--stage"]).success();

    let staged = f.staged_lock();
    assert!(staged.contains("name = \"extra\""), "{staged}");
    assert!(staged.contains("source = \"git+"), "unpatched: {staged}");
}

#[test]
fn test_repin_stage_with_a_dependency_removed_while_patched_stages_a_lock_without_it() {
    let f = Fx::new();
    f.add_path_dep();
    f.cargo(&["generate-lockfile"]);
    git(&f.consumer, &["add", "-A"]);
    git(&f.consumer, &["commit", "-q", "-m", "extra"]);
    f.apply();
    f.remove_path_dep();

    f.repin(&["--stage"]).success();

    let staged = f.staged_lock();
    assert!(!staged.contains("name = \"extra\""), "{staged}");
    assert!(staged.contains("source = \"git+"), "unpatched: {staged}");
}

#[test]
fn test_repin_of_a_git_dependency_added_while_patched_moves_it() {
    let f = Fx::new();
    let (_, url2, first2) = upstream(&f.tmp.path().join("upstream2"), "other");
    let checkout2 = clone(&url2, &f.tmp.path().join("search/dev/other"));
    local_commit(&checkout2);
    f.apply();
    let manifest = f.read("Cargo.toml");
    fs::write(
        f.consumer.join("Cargo.toml"),
        format!("{manifest}other = {{ git = \"{url2}\", rev = \"{first2}\" }}\n"),
    )
    .unwrap();

    f.repin(&["other", "--stage"]).success();

    let staged = f.staged_lock();
    assert!(staged.contains("name = \"other\""), "{staged}");
    assert!(staged.contains("source = \"git+"), "unpatched: {staged}");
}

#[test]
fn test_repin_that_cargo_refuses_puts_everything_back_patch_and_saved_lock_included() {
    let f = Fx::new();
    f.apply();
    // The new upstream commit renames the crate, so `dep` no longer resolves there.
    fs::write(
        f.upstream.join("Cargo.toml"),
        "[package]\nname = \"renamed\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    git(&f.upstream, &["commit", "-q", "-am", "rename"]);
    git(&f.checkout, &["pull", "-q", "--ff-only"]);
    let before = (
        f.read("Cargo.toml"),
        f.read("Cargo.lock"),
        fs::read_to_string(f.patch_file()).unwrap(),
        fs::read_to_string(f.saved_lock()).unwrap(),
    );

    let stderr = stderr_of(f.repin(&["--stage"]).failure());

    assert!(stderr.contains(errmsg::REPIN_LOCK_FAILED), "{stderr}");
    let after = (
        f.read("Cargo.toml"),
        f.read("Cargo.lock"),
        fs::read_to_string(f.patch_file()).unwrap(),
        fs::read_to_string(f.saved_lock()).unwrap(),
    );
    assert_eq!(before, after);
    assert!(f.staged().is_empty());
}

#[test]
fn test_repin_keeps_the_applied_checkout_among_several() {
    let f = Fx::new();
    clone(&f.url, &f.tmp.path().join("search/wt/dep"));
    let search = f.search();
    f.cmd_in(
        &f.consumer,
        &[
            "--yes",
            "--pick",
            "dev/dep",
            "--search-path",
            search.to_str().unwrap(),
        ],
    )
    .assert()
    .success();
    let head = f.advance_pushed();

    f.repin(&[]).success();

    assert!(f.read("Cargo.toml").contains(&head));
}

// ---- --reapply: the git-hook form of apply -----------------------------------

impl Fx {
    fn reapply(&self, extra: &[&str]) -> assert_cmd::assert::Assert {
        let search = self.search();
        let mut args = vec!["--reapply", "--search-path", search.to_str().unwrap()];
        args.extend_from_slice(extra);
        self.cmd_in(&self.consumer, &args).assert()
    }
}

#[test]
fn test_reapply_with_no_patch_file_applies_the_configs_set_and_says_only_what_it_edited() {
    let f = Fx::new();

    let out = f.reapply(&[]).success().get_output().clone();

    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.stdout.is_empty(), "{out:?}");
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.contains(".gitignore"), "{err}");
    assert!(f.patch_file().exists(), "a fresh worktree gets its pins");
}

#[test]
fn test_reapply_patches_the_lock_again_without_asking_or_saying_anything() {
    let f = Fx::new();
    f.apply();
    fs::copy(f.saved_lock(), f.consumer.join("Cargo.lock")).unwrap();
    assert!(f.lock_source_of_dep_is_git());

    let out = f.reapply(&[]).success().get_output().clone();

    assert!(out.stdout.is_empty() && out.stderr.is_empty(), "{out:?}");
    assert!(!f.lock_source_of_dep_is_git(), "patched again");
}

#[test]
fn test_reapply_that_finds_several_checkouts_skips_with_one_stderr_line_and_exits_0() {
    let f = Fx::new();
    f.apply();
    let patch = fs::read_to_string(f.patch_file()).unwrap();
    // The patched checkout moves away; two others match the repository.
    fs::rename(&f.checkout, f.tmp.path().join("search/dev/moved")).unwrap();
    clone(&f.url, &f.tmp.path().join("search/wt/dep"));

    let out = f.reapply(&[]).success().get_output().clone();

    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.stdout.is_empty(), "{:?}", out.stdout);
    assert_eq!(stderr.trim().lines().count(), 1, "{stderr}");
    assert!(
        stderr.contains("skipped upstream") && stderr.contains(errmsg::SKIPPED_AMBIGUOUS),
        "{stderr}"
    );
    assert_eq!(fs::read_to_string(f.patch_file()).unwrap(), patch);
}

#[test]
fn test_reapply_outside_a_cargo_project_is_one_stderr_line_and_exit_0() {
    let f = Fx::new();
    let elsewhere = f.tmp.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();

    let out = f
        .cmd_in(&elsewhere, &["--reapply"])
        .assert()
        .success()
        .get_output()
        .clone();

    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(stderr.trim().lines().count(), 1, "{stderr}");
    assert!(stderr.contains("not re-applied"), "{stderr}");
}

#[test]
fn test_apply_over_an_unpatched_lock_refreshes_the_saved_lock_for_clear() {
    let f = Fx::new();
    f.apply();
    // A checkout or merge brought in a newer unpatched lock.
    let newer = format!(
        "{}# from another branch\n",
        fs::read_to_string(f.saved_lock()).unwrap()
    );
    fs::write(f.consumer.join("Cargo.lock"), &newer).unwrap();

    f.reapply(&[]).success();

    assert_eq!(fs::read_to_string(f.saved_lock()).unwrap(), newer);
    f.cmd_in(&f.consumer, &["clear"]).assert().success();
    assert_eq!(f.read("Cargo.lock"), newer);
}

// ---- the whole flow under hand-written git hooks -----------------------------

impl Fx {
    /// The four hooks the README shows, as plain scripts calling the built
    /// binary the way `cargo local-pins` does.
    fn install_hooks(&self) {
        let bin = Command::cargo_bin("cargo-local-pins").unwrap();
        let bin = bin.get_program().to_string_lossy().into_owned();
        let env = format!(
            "export CARGO_HOME='{}' XDG_CONFIG_HOME='{}'\n",
            self.tmp.path().join("cargo-home").display(),
            self.tmp.path().join("xdg").display()
        );
        let search = self.search();
        let run = |verb: &str| {
            format!(
                "'{bin}' local-pins {verb} --search-path '{}'",
                search.display()
            )
        };
        let hooks = [
            ("pre-commit", format!("{}\n", run("repin --stage"))),
            ("post-commit", format!("{} || true\n", run("--reapply"))),
            (
                "post-checkout",
                format!("[ \"$3\" = 1 ] || exit 0\n{} || true\n", run("--reapply")),
            ),
            ("post-merge", format!("{} || true\n", run("--reapply"))),
        ];
        for (name, body) in hooks {
            let path = self.consumer.join(".git/hooks").join(name);
            fs::write(&path, format!("#!/bin/sh\n{env}{body}")).unwrap();
            let mut perms = fs::metadata(&path).unwrap().permissions();
            std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
            fs::set_permissions(&path, perms).unwrap();
        }
    }

    fn edit_and_commit(&self) {
        fs::write(
            self.consumer.join("src/main.rs"),
            "fn main() { /* edit */ }\n",
        )
        .unwrap();
        git(&self.consumer, &["add", "src/main.rs"]);
        git(&self.consumer, &["commit", "-q", "-m", "edit"]);
    }
}

#[test]
fn test_without_the_hooks_a_commit_carries_the_old_pin() {
    let f = Fx::new();
    f.apply();
    f.advance_pushed();

    f.edit_and_commit();

    assert!(git(&f.consumer, &["show", "HEAD:Cargo.toml"]).contains(&f.first));
}

#[test]
fn test_pre_commit_then_post_commit_commit_the_new_pin_and_unpatched_lock_then_patch_again() {
    let f = Fx::new();
    f.apply();
    let head = f.advance_unpushed();
    f.install_hooks();

    f.edit_and_commit();

    let committed = git(&f.consumer, &["show", "--name-only", "--format=", "HEAD"]);
    let mut files: Vec<&str> = committed.lines().collect();
    files.sort();
    assert_eq!(files, ["Cargo.lock", "Cargo.toml", "src/main.rs"]);
    assert!(git(&f.consumer, &["show", "HEAD:Cargo.toml"]).contains(&head));
    let lock = git(&f.consumer, &["show", "HEAD:Cargo.lock"]);
    assert!(
        lock.contains(&format!("#{head}")) && lock.contains("source = \"git+"),
        "{lock}"
    );
    assert!(f.patch_file().exists());
    assert!(
        !f.lock_source_of_dep_is_git(),
        "post-commit patched the working tree again"
    );
    f.cmd_in(&f.consumer, &["check"]).assert().success();
    // Only the patched lock (and the .gitignore entry apply added) differ from HEAD.
    let dirty = git(
        &f.consumer,
        &["status", "--porcelain", "--untracked-files=no"],
    );
    assert!(dirty.contains("M Cargo.lock"), "{dirty}");
    assert!(
        !dirty.contains("Cargo.toml") && !dirty.contains("main.rs"),
        "{dirty}"
    );
}

#[test]
fn test_post_checkout_and_post_merge_patch_the_working_tree_again() {
    let f = Fx::new();
    f.apply();
    f.install_hooks();
    let unpatched = |f: &Fx| fs::copy(f.saved_lock(), f.consumer.join("Cargo.lock")).unwrap();

    unpatched(&f);
    git(&f.consumer, &["checkout", "-q", "-b", "topic"]);
    assert!(!f.lock_source_of_dep_is_git(), "post-checkout");

    unpatched(&f);
    git(&f.consumer, &["checkout", "-q", "main"]);
    git(&f.consumer, &["merge", "-q", "topic"]);
    assert!(!f.lock_source_of_dep_is_git(), "post-merge");
}
