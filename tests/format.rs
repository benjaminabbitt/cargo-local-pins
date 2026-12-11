//! Output formats, exit codes and the companion contract.
//!
//! `--format text|json`; json is the default when stdout is not a terminal
//! (it never is here). Failures are said on stderr: under json, the
//! diagnostic's envelope (`code`, `args`, `message`).

mod common;

use assert_cmd::Command;
use common::{clone, consumer, consumer_of, lib_crate, local_commit, upstream, upstream_ws};
use predicates::prelude::*;
use std::path::PathBuf;
use tempfile::TempDir;

struct Fx {
    tmp: TempDir,
    consumer: PathBuf,
}

impl Fx {
    /// upstream crate `dep`, a consumer pinning it, and clones at `labels`.
    fn new(labels: &[&str]) -> Self {
        let tmp = TempDir::new().unwrap();
        let (_, url, rev) = upstream(&tmp.path().join("upstream"), "dep");
        for label in labels {
            clone(&url, &tmp.path().join("search").join(label));
        }
        let consumer = consumer(&tmp.path().join("consumer"), "dep", &url, &rev);
        Fx { tmp, consumer }
    }

    fn bin(&self, name: &str) -> Command {
        let mut cmd = Command::cargo_bin(name).unwrap();
        cmd.current_dir(&self.consumer)
            .env("XDG_CONFIG_HOME", self.tmp.path().join("xdg"))
            .env("CARGO_HOME", self.tmp.path().join("cargo-home"));
        cmd
    }

    /// `cargo local-pins <args> --search-path <search>`.
    fn run(&self, args: &[&str]) -> assert_cmd::assert::Assert {
        let search = self.tmp.path().join("search");
        self.bin("cargo-local-pins")
            .arg("local-pins")
            .args(args)
            .args(["--search-path", search.to_str().unwrap()])
            .assert()
    }

    fn checkout(&self, label: &str) -> PathBuf {
        self.tmp.path().join("search").join(label)
    }
}

fn json(bytes: &[u8]) -> serde_json::Value {
    serde_json::from_slice(bytes)
        .unwrap_or_else(|e| panic!("not json ({e}): {}", String::from_utf8_lossy(bytes)))
}

/// An answer: the family's envelope, its `value` returned once the envelope
/// itself is checked.
fn answer(bytes: &[u8], type_name: &str) -> serde_json::Value {
    let v = json(bytes);
    assert_eq!(v["tidemark"], 1, "{v}");
    assert_eq!(v["source"], "local-pins", "{v}");
    assert_eq!(v["type"], type_name, "{v}");
    assert!(v["error"].is_null(), "{v}");
    v["value"].clone()
}

// ---- apply ---------------------------------------------------------------

#[test]
fn test_apply_off_a_terminal_answers_in_json() {
    let f = Fx::new(&["dev/dep"]);

    let out = f.run(&["--dry-run"]).success().get_output().stdout.clone();

    let v = answer(&out, "local-pins.cli.v1.Apply");
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["written"], serde_json::Value::Null);
    assert_eq!(v["patched"][0]["name"], "dep");
    assert_eq!(v["patched"][0]["label"], "dev/dep");
    assert_eq!(
        v["patched"][0]["path"],
        f.checkout("dev/dep").to_str().unwrap()
    );
    assert!(
        v["patched"][0]["url"]
            .as_str()
            .unwrap()
            .starts_with("file://")
    );
    assert_eq!(v["kept"], serde_json::json!([]));
    assert!(
        v["patch"].as_str().unwrap().contains("[patch."),
        "the file's text: {v}"
    );
}

#[test]
fn test_apply_json_reports_what_it_wrote() {
    let f = Fx::new(&["dev/dep"]);

    let out = f.run(&["--yes"]).success().get_output().stdout.clone();

    let v = answer(&out, "local-pins.cli.v1.Apply");
    assert_eq!(v["dry_run"], false);
    assert_eq!(
        v["written"],
        f.consumer.join(".cargo/local-pins.toml").to_str().unwrap()
    );
}

#[test]
fn test_apply_json_lists_kept_dependencies_with_a_reason() {
    let f = Fx::new(&[]);

    let out = f.run(&["--yes"]).success().get_output().stdout.clone();

    let v = answer(&out, "local-pins.cli.v1.Apply");
    assert_eq!(v["patched"], serde_json::json!([]));
    assert_eq!(v["kept"][0]["name"], "dep");
    assert_eq!(v["kept"][0]["reason"], "no-checkout");
}

#[test]
fn test_apply_format_text_answers_in_words() {
    let f = Fx::new(&["dev/dep"]);

    f.run(&["--format", "text", "--dry-run"]).success().stdout(
        predicate::str::contains("patch  dep -> dev/dep").and(predicate::str::contains("[patch.")),
    );
}

#[test]
fn test_unknown_format_is_refused() {
    let f = Fx::new(&["dev/dep"]);

    f.run(&["--format", "xml", "--dry-run"]).code(48);
}

// ---- failures ------------------------------------------------------------

#[test]
fn test_ambiguity_off_a_terminal_is_a_json_failure_document_and_refused() {
    let f = Fx::new(&["dev/dep", "wt/dep"]);

    // Named, so the ambiguity is refused rather than skipped.
    let out = f
        .run(&["--yes", "dep"])
        .code(48)
        .get_output()
        .stdout
        .clone();

    let v = json(&out);
    assert_eq!(v["error"]["code"], "local-pins-ambiguous-checkout");
    assert!(
        v["error"]["message"].as_str().unwrap().contains("--pick"),
        "{v}"
    );
    let text = v.to_string();
    assert!(text.contains("dev/dep") && text.contains("wt/dep"), "{v}");
}

#[test]
fn test_failure_format_text_is_words_on_stderr() {
    let f = Fx::new(&["dev/dep", "wt/dep"]);

    f.run(&["--format", "text", "--yes", "dep"])
        .code(48)
        .stderr(predicate::str::contains("--pick").and(predicate::str::starts_with("{").not()));
}

#[test]
fn test_unused_patch_is_a_failure_exit() {
    let f = Fx::new(&["dev/dep"]);
    let manifest = f.consumer.join("Cargo.toml");
    let text = std::fs::read_to_string(&manifest)
        .unwrap()
        .replace("rev =", "version = \"0.1\", rev =");
    std::fs::write(&manifest, text).unwrap();
    let dep = f.checkout("dev/dep").join("Cargo.toml");
    let text = std::fs::read_to_string(&dep)
        .unwrap()
        .replace("0.1.0", "0.2.0");
    std::fs::write(&dep, text).unwrap();

    let out = f.run(&["--yes"]).code(32).get_output().stdout.clone();

    assert_eq!(json(&out)["error"]["code"], "local-pins-patch-not-used");
}

// ---- scan ----------------------------------------------------------------

#[test]
fn test_scan_json_is_an_array_of_checkouts() {
    let f = Fx::new(&["dev/dep"]);
    let search = f.tmp.path().join("search");

    let out = f
        .bin("cargo-local-pins")
        .args([
            "local-pins",
            "scan",
            "--search-path",
            search.to_str().unwrap(),
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let v = answer(&out, "local-pins.cli.v1.Scan");
    assert_eq!(v[0]["label"], "dev/dep");
    assert_eq!(v[0]["path"], f.checkout("dev/dep").to_str().unwrap());
    assert!(v[0]["remotes"][0].as_str().unwrap().starts_with("file://"));
}

// ---- crates that exist only locally -----------------------------------------

#[test]
fn test_apply_patches_a_crate_only_the_local_checkout_has() {
    let tmp = TempDir::new().unwrap();
    let (url, pushed) = upstream_ws(&tmp.path().join("upstream"), &["dep"]);
    let checkout = clone(&url, &tmp.path().join("search/dev/up"));
    // An unpushed commit adds crate `fresh`; the pinned (pushed) rev lacks it,
    // so the project's graph does not resolve until it is patched.
    lib_crate(&checkout.join("fresh"), "fresh");
    let manifest = checkout.join("Cargo.toml");
    let text = std::fs::read_to_string(&manifest)
        .unwrap()
        .replace("\"dep\"]", "\"dep\", \"fresh\"]");
    std::fs::write(&manifest, text).unwrap();
    local_commit(&checkout);
    let consumer = consumer_of(&tmp.path().join("consumer"), &[("fresh", &url, &pushed)]);
    let f = Fx { tmp, consumer };

    f.run(&["--yes"]).success();

    let out = std::process::Command::new(std::env::var("CARGO").unwrap_or("cargo".into()))
        .args(["metadata", "--format-version", "1"])
        .current_dir(&f.consumer)
        .env("CARGO_HOME", f.tmp.path().join("cargo-home"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let meta = json(&out.stdout);
    let fresh = meta["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "fresh")
        .unwrap();
    assert!(
        fresh["source"].is_null(),
        "fresh comes from the checkout: {fresh}"
    );
}

// ---- the companion contract ----------------------------------------------------

#[test]
fn test_version_json_names_the_tool() {
    let f = Fx::new(&[]);

    let out = f
        .bin("cargo-local-pins")
        .args(["local-pins", "version", "--format", "json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    assert_eq!(
        answer(&out, "local-pins.cli.v1.Version"),
        serde_json::json!({"name": "local-pins", "version": env!("CARGO_PKG_VERSION")})
    );
}

#[test]
fn test_companion_program_prints_the_loadout_as_yaml() {
    let f = Fx::new(&[]);

    let out = f
        .bin("ctxloom-companion-local-pins")
        .args(["loadout", "--format", "yaml"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let doc = String::from_utf8(out).unwrap();
    assert_eq!(doc, local_pins::LOADOUT);
}

#[test]
fn test_loadout_carries_a_fragment_with_a_premise_and_tooling() {
    let doc = local_pins::LOADOUT;

    assert!(
        doc.contains("\nrun:\n") || doc.starts_with("run:\n"),
        "{doc}"
    );
    assert!(doc.contains("  fragments:\n    local-pins:\n"), "{doc}");
    assert!(doc.contains("      premise: "), "{doc}");
    assert!(
        doc.contains("\ninit:\n") && doc.contains("  tooling: "),
        "{doc}"
    );
}

#[test]
fn test_companion_program_refuses_loadout_in_json() {
    let f = Fx::new(&[]);

    let out = f
        .bin("ctxloom-companion-local-pins")
        .args(["loadout", "--format", "json"])
        .assert()
        .code(48)
        .get_output()
        .stdout
        .clone();

    assert_eq!(json(&out)["error"]["code"], "companion-loadout-format");
}

#[test]
fn test_companion_program_runs_the_same_commands() {
    let f = Fx::new(&["dev/dep"]);
    let search = f.tmp.path().join("search");

    f.bin("ctxloom-companion-local-pins")
        .args([
            "scan",
            "--format",
            "text",
            "--search-path",
            search.to_str().unwrap(),
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("dev/dep\t"));
}
