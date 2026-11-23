//! Choosing what to patch when a project pins several repositories, each with
//! several local checkouts.
//!
//! Fixture, in a temp dir:
//!   alpha/   upstream repo, a workspace of crates `alpha-core`, `alpha-extra`
//!   beta/    upstream repo, a workspace of crate `beta-core`
//!   search/dev/{alpha,beta}, search/wt/{alpha,beta}   clones of each
//!   consumer/  depends on all three crates by git url + rev
//! The binary runs as `cargo-local-pins local-pins ...` with no terminal.

mod common;

use assert_cmd::Command;
use common::{clone, consumer_of, upstream_ws};
use local_pins::errmsg;
use predicates::prelude::*;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

struct Fx {
    tmp: TempDir,
    consumer: PathBuf,
}

impl Fx {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let (alpha, alpha_rev) =
            upstream_ws(&tmp.path().join("alpha"), &["alpha-core", "alpha-extra"]);
        let (beta, beta_rev) = upstream_ws(&tmp.path().join("beta"), &["beta-core"]);
        for side in ["dev", "wt"] {
            clone(&alpha, &tmp.path().join("search").join(side).join("alpha"));
            clone(&beta, &tmp.path().join("search").join(side).join("beta"));
        }
        let consumer = consumer_of(
            &tmp.path().join("consumer"),
            &[
                ("alpha-core", &alpha, &alpha_rev),
                ("alpha-extra", &alpha, &alpha_rev),
                ("beta-core", &beta, &beta_rev),
            ],
        );
        Fx { tmp, consumer }
    }

    fn run(&self, args: &[&str]) -> assert_cmd::assert::Assert {
        let search = self.tmp.path().join("search");
        Command::cargo_bin("cargo-local-pins")
            .unwrap()
            .args(["local-pins", "--format", "text"])
            .args(["--search-path", search.to_str().unwrap(), "--yes"])
            .args(args)
            .current_dir(&self.consumer)
            .env("XDG_CONFIG_HOME", self.tmp.path().join("xdg"))
            .env("CARGO_HOME", self.tmp.path().join("cargo-home"))
            .assert()
    }

    /// Where cargo resolves `name` from: Some(dir) for a path patch, None
    /// while it still comes from git.
    fn patched_to(&self, name: &str) -> Option<PathBuf> {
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
            .find(|p| p["name"] == name)
            .unwrap();
        if pkg["source"].is_string() {
            return None;
        }
        let manifest = Path::new(pkg["manifest_path"].as_str().unwrap());
        Some(manifest.parent().unwrap().to_path_buf())
    }

    fn checkout(&self, label: &str, krate: &str) -> PathBuf {
        self.tmp.path().join("search").join(label).join(krate)
    }

    fn patch_file_exists(&self) -> bool {
        self.consumer.join(".cargo/local-pins.toml").exists()
    }
}

fn count(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

// ---- ambiguity is reported per repository -----------------------------------

#[test]
fn test_ambiguity_is_reported_once_per_repo_naming_its_crates() {
    let f = Fx::new();

    let out = f.run(&[]).failure().get_output().stderr.clone();
    let stderr = String::from_utf8(out).unwrap();

    assert_eq!(count(&stderr, errmsg::AMBIGUOUS_CHECKOUT), 1, "{stderr}");
    assert_eq!(
        count(&stderr, "dev/alpha"),
        1,
        "one block for alpha:\n{stderr}"
    );
    assert_eq!(
        count(&stderr, "dev/beta"),
        1,
        "one block for beta:\n{stderr}"
    );
    assert!(
        stderr.contains("alpha-core") && stderr.contains("alpha-extra"),
        "{stderr}"
    );
    assert!(!f.patch_file_exists());
}

// ---- picks ------------------------------------------------------------------

#[test]
fn test_pick_for_one_repo_leaves_another_ambiguous_not_unknown() {
    let f = Fx::new();

    let out = f
        .run(&["--pick", "wt/alpha"])
        .failure()
        .get_output()
        .stderr
        .clone();
    let stderr = String::from_utf8(out).unwrap();

    assert!(!stderr.contains(errmsg::UNKNOWN_PICK), "{stderr}");
    assert!(stderr.contains(errmsg::AMBIGUOUS_CHECKOUT), "{stderr}");
    assert!(
        stderr.contains("dev/beta") && !stderr.contains("dev/alpha"),
        "{stderr}"
    );
}

#[test]
fn test_one_pick_per_repo_resolves_all() {
    let f = Fx::new();

    f.run(&["--pick", "wt/alpha", "--pick", "dev/beta"])
        .success();

    assert_eq!(
        f.patched_to("alpha-core"),
        Some(f.checkout("wt/alpha", "alpha-core"))
    );
    assert_eq!(
        f.patched_to("alpha-extra"),
        Some(f.checkout("wt/alpha", "alpha-extra"))
    );
    assert_eq!(
        f.patched_to("beta-core"),
        Some(f.checkout("dev/beta", "beta-core"))
    );
}

#[test]
fn test_pick_keyed_by_repo_name() {
    let f = Fx::new();

    f.run(&["--pick", "alpha=wt", "--pick", "beta=dev"])
        .success();

    assert_eq!(
        f.patched_to("alpha-extra"),
        Some(f.checkout("wt/alpha", "alpha-extra"))
    );
    assert_eq!(
        f.patched_to("beta-core"),
        Some(f.checkout("dev/beta", "beta-core"))
    );
}

#[test]
fn test_bare_pick_by_a_substring_of_the_labels_resolves_all() {
    let f = Fx::new();

    // "w" is no whole component of any label, but part of wt/alpha, wt/beta.
    f.run(&["--pick", "w"]).success();

    assert_eq!(
        f.patched_to("alpha-core"),
        Some(f.checkout("wt/alpha", "alpha-core"))
    );
    assert_eq!(
        f.patched_to("beta-core"),
        Some(f.checkout("wt/beta", "beta-core"))
    );
}

#[test]
fn test_pick_matching_no_checkout_anywhere_is_unknown() {
    let f = Fx::new();

    f.run(&["--pick", "nope"]).failure().stderr(
        predicate::str::contains(errmsg::UNKNOWN_PICK).and(predicate::str::contains("nope")),
    );
}

// ---- choosing what to patch ---------------------------------------------------

#[test]
fn test_positional_repo_name_patches_only_that_repo() {
    let f = Fx::new();

    f.run(&["alpha", "--pick", "dev"])
        .success()
        .stdout(predicate::str::contains("beta-core"));

    assert_eq!(
        f.patched_to("alpha-core"),
        Some(f.checkout("dev/alpha", "alpha-core"))
    );
    assert_eq!(f.patched_to("beta-core"), None, "beta stays on its pin");
}

#[test]
fn test_positional_selection_ignores_ambiguity_elsewhere() {
    let f = Fx::new();

    // beta is ambiguous, but not selected: it must not block alpha.
    f.run(&["alpha", "--pick", "wt/alpha"]).success();

    assert_eq!(
        f.patched_to("alpha-core"),
        Some(f.checkout("wt/alpha", "alpha-core"))
    );
}

#[test]
fn test_positional_crate_name_patches_that_crate() {
    let f = Fx::new();

    f.run(&["beta-core", "--pick", "wt"]).success();

    assert_eq!(
        f.patched_to("beta-core"),
        Some(f.checkout("wt/beta", "beta-core"))
    );
    assert_eq!(f.patched_to("alpha-core"), None);
}

#[test]
fn test_positional_name_matching_nothing_fails() {
    let f = Fx::new();

    f.run(&["gamma"]).failure().stderr(
        predicate::str::contains(errmsg::UNKNOWN_SELECTION).and(predicate::str::contains("gamma")),
    );
    assert!(!f.patch_file_exists());
}
