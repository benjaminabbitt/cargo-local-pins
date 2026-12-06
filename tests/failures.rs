//! Failures found running local-pins on real projects, each reproduced.

mod common;

use assert_cmd::Command;
use common::{clone, consumer, git, upstream};
use local_pins::errmsg;
use predicates::prelude::*;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

struct Fx {
    tmp: TempDir,
    consumer: PathBuf,
    checkout: PathBuf,
}

impl Fx {
    /// upstream crate `dep` 0.1.0, one clone of it, and a consumer pinning
    /// upstream's head with a resolved Cargo.lock.
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let (_, url, rev) = upstream(&tmp.path().join("upstream"), "dep");
        let checkout = clone(&url, &tmp.path().join("search/dev/dep"));
        let consumer = consumer(&tmp.path().join("consumer"), "dep", &url, &rev);
        let f = Fx {
            tmp,
            consumer,
            checkout,
        };
        f.cargo(&["generate-lockfile"]);
        f
    }

    fn cargo(&self, args: &[&str]) -> std::process::Output {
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
        out
    }

    fn run(&self, args: &[&str]) -> assert_cmd::assert::Assert {
        let search = self.tmp.path().join("search");
        Command::cargo_bin("cargo-local-pins")
            .unwrap()
            .args(["local-pins", "--format", "text"])
            .args(args)
            .args(["--search-path", search.to_str().unwrap()])
            .current_dir(&self.consumer)
            .env("XDG_CONFIG_HOME", self.tmp.path().join("xdg"))
            .env("CARGO_HOME", self.tmp.path().join("cargo-home"))
            .assert()
    }

    /// `cargo local-pins --format text <args>`, with no search path.
    fn bare(&self, args: &[&str]) -> assert_cmd::assert::Assert {
        Command::cargo_bin("cargo-local-pins")
            .unwrap()
            .args(["local-pins", "--format", "text"])
            .args(args)
            .current_dir(&self.consumer)
            .env("XDG_CONFIG_HOME", self.tmp.path().join("xdg"))
            .env("CARGO_HOME", self.tmp.path().join("cargo-home"))
            .assert()
    }

    /// `cargo local-pins --format json --yes <args>` against the search path.
    fn json(&self, args: &[&str]) -> serde_json::Value {
        let search = self.tmp.path().join("search");
        let out = Command::cargo_bin("cargo-local-pins")
            .unwrap()
            .args(["local-pins", "--format", "json"])
            .args(args)
            .args(["--search-path", search.to_str().unwrap()])
            .current_dir(&self.consumer)
            .env("XDG_CONFIG_HOME", self.tmp.path().join("xdg"))
            .env("CARGO_HOME", self.tmp.path().join("cargo-home"))
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["type"], "local-pins.cli.v1.Apply", "{v}");
        v["value"].clone()
    }

    fn lock(&self) -> String {
        fs::read_to_string(self.consumer.join("Cargo.lock")).unwrap()
    }

    /// Set the checkout's `dep` version and commit it there.
    fn bump_checkout(&self, version: &str) {
        set_version(&self.checkout.join("Cargo.toml"), version);
        git(&self.checkout, &["commit", "-q", "-am", "bump"]);
    }

    /// Bump the checkout's `dep` from whatever version it has to `version`.
    fn bump_checkout_again(&self, version: &str) {
        let manifest = self.checkout.join("Cargo.toml");
        let text = fs::read_to_string(&manifest).unwrap();
        let line = text
            .lines()
            .find(|l| l.starts_with("version = "))
            .unwrap()
            .to_string();
        fs::write(
            &manifest,
            text.replacen(&line, &format!("version = \"{version}\""), 1),
        )
        .unwrap();
        git(&self.checkout, &["commit", "-q", "-am", "bump again"]);
    }

    /// The directory cargo now resolves `dep` from, None while from git.
    fn dep_dir(&self) -> Option<PathBuf> {
        let out = self.cargo(&["metadata", "--format-version", "1"]);
        let meta: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let pkg = meta["packages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "dep")
            .unwrap();
        if pkg["source"].is_string() {
            return None;
        }
        Some(
            Path::new(pkg["manifest_path"].as_str().unwrap())
                .parent()
                .unwrap()
                .to_path_buf(),
        )
    }
}

fn set_version(manifest: &Path, version: &str) {
    let text = fs::read_to_string(manifest).unwrap();
    let text = text.replacen(
        "version = \"0.1.0\"",
        &format!("version = \"{version}\""),
        1,
    );
    fs::write(manifest, text).unwrap();
}

// Found on taskloom: a checkout cargo cannot use (behind the pin) was
// refused and its patch file removed, but the verifying `cargo metadata`
// had already written `[[patch.unused]]` into Cargo.lock, and it stayed.
#[test]
fn test_failed_apply_leaves_cargo_lock_as_it_was() {
    let f = Fx::new();
    let manifest = f.consumer.join("Cargo.toml");
    let text = fs::read_to_string(&manifest)
        .unwrap()
        .replace("rev =", "version = \"0.1\", rev =");
    fs::write(&manifest, text).unwrap();
    f.cargo(&["generate-lockfile"]);
    f.bump_checkout("0.2.0");
    let before = f.lock();

    f.run(&["--yes"]).failure();

    assert_eq!(f.lock(), before);
    assert!(!f.consumer.join(".cargo/local-pins.toml").exists());
}

// The usual state while developing: the checkout has moved on past the
// locked version (a patch-level bump). The patch must take, not be refused
// as unused because the lock still names the old version.
#[test]
fn test_apply_checkout_ahead_of_the_locked_version_takes() {
    let f = Fx::new();
    f.bump_checkout("0.1.1");

    f.run(&["--yes"]).success();

    assert_eq!(f.dep_dir(), Some(f.checkout.clone()));
}

// Same, with a minor bump (a semver-incompatible version for 0.x).
#[test]
fn test_apply_checkout_a_minor_version_ahead_takes() {
    let f = Fx::new();
    f.bump_checkout("0.2.0");

    f.run(&["--yes"]).success();

    assert_eq!(f.dep_dir(), Some(f.checkout.clone()));
}

// Found on ctxloom: after `clear`, Cargo re-resolved the lock from scratch
// and it drifted from the original (other versions of windows-sys and
// heck). `clear` must put back the lock exactly as it was before the first
// patch, with no cargo run needed in between.
#[test]
fn test_clear_restores_the_lock_from_before_patching() {
    let f = Fx::new();
    f.bump_checkout("0.1.1");
    let before = f.lock();
    f.run(&["--yes"]).success();
    assert_ne!(f.lock(), before, "the patch changed the lock");

    f.bare(&["clear"]).success();

    assert_eq!(f.lock(), before);
}

#[test]
fn test_clear_after_two_applies_restores_the_first_lock() {
    let f = Fx::new();
    f.bump_checkout("0.1.1");
    let before = f.lock();
    f.run(&["--yes"]).success();
    f.bump_checkout_again("0.1.2");
    f.run(&["--yes"]).success();

    f.bare(&["clear"]).success();

    assert_eq!(f.lock(), before);
}

#[test]
fn test_failed_first_apply_leaves_nothing_for_clear_to_restore() {
    let f = Fx::new();
    let manifest = f.consumer.join("Cargo.toml");
    let text = fs::read_to_string(&manifest)
        .unwrap()
        .replace("rev =", "version = \"0.1\", rev =");
    fs::write(&manifest, text).unwrap();
    f.cargo(&["generate-lockfile"]);
    f.bump_checkout("0.2.0");
    f.run(&["--yes"]).failure();
    // The lock changes for reasons of its own after the failed apply.
    let changed = format!("{}# edited\n", f.lock());
    fs::write(f.consumer.join("Cargo.lock"), &changed).unwrap();

    f.bare(&["clear"]).success();

    assert_eq!(f.lock(), changed, "no saved lock from a failed apply");
}

// Found dogfooding: `--pick extract-substrate` matched no checkout, and the
// error named none of the checkouts it could have picked.
#[test]
fn test_unknown_bare_pick_lists_the_checkouts_to_choose_from() {
    let f = Fx::new();
    let url = format!("file://{}", f.tmp.path().join("upstream").display());
    clone(&url, &f.tmp.path().join("search/wt/dep"));

    f.run(&["--yes", "--pick", "nope"]).failure().stderr(
        predicates::str::contains("nope")
            .and(predicates::str::contains("dev/dep"))
            .and(predicates::str::contains("wt/dep")),
    );
}

// Found on taskloom: a checkout behind the pinned version (harp 0.1.1 for a
// pinned 0.1.2) was patched in without a word. It is still patched (the
// user chose it) but the report says it is behind.
#[test]
fn test_apply_checkout_behind_the_pin_patches_and_warns() {
    let f = Fx::new();
    f.bump_checkout("0.0.9");

    f.run(&["--yes"]).success().stdout(
        predicate::str::contains(errmsg::BEHIND_PIN)
            .and(predicate::str::contains("0.0.9"))
            .and(predicate::str::contains("0.1.0")),
    );

    assert_eq!(f.dep_dir(), Some(f.checkout.clone()));
}

#[test]
fn test_apply_checkout_behind_the_pin_reports_both_versions_in_json() {
    let f = Fx::new();
    f.bump_checkout("0.0.9");

    let report = f.json(&["--yes"]);

    let row = &report["patched"][0];
    assert_eq!(row["name"], "dep");
    assert_eq!(row["behind_pin"]["pinned"], "0.1.0");
    assert_eq!(row["behind_pin"]["checkout"], "0.0.9");
}

#[test]
fn test_apply_checkout_at_or_ahead_of_the_pin_does_not_warn() {
    let f = Fx::new();
    f.bump_checkout("0.1.1");

    f.run(&["--yes"])
        .success()
        .stdout(predicate::str::contains(errmsg::BEHIND_PIN).not());
    let report = f.json(&["--yes"]);
    assert!(report["patched"][0]["behind_pin"].is_null(), "{report}");
}
