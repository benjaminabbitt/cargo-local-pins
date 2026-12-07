//! Keeping a patched Cargo.lock out of commits and pushes.
//!
//! While a local-pins patch is active, cargo resolves the patched crates from
//! a path and the lock loses their git `source`. `check` refuses a lock in
//! that state (staged, or at HEAD); `hook pre-tool`, run by ctxloom before an
//! agent's shell command, applies it to `git commit` and `git push`.
//!
//! Fixture, in a temp dir:
//!   upstream/        crate `dep`, committed
//!   search/dev/dep   a clone of it
//!   consumer/        depends on `dep` by git url + rev; Cargo.lock resolved
//!                    and everything committed

mod common;

use assert_cmd::Command;
use common::{clone, consumer, git, upstream};
use local_pins::errmsg;
use predicates::prelude::*;
use std::path::PathBuf;
use tempfile::TempDir;

struct Fx {
    tmp: TempDir,
    consumer: PathBuf,
}

impl Fx {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let (_, url, rev) = upstream(&tmp.path().join("upstream"), "dep");
        clone(&url, &tmp.path().join("search/dev/dep"));
        let consumer = consumer(&tmp.path().join("consumer"), "dep", &url, &rev);
        let f = Fx { tmp, consumer };
        let out = std::process::Command::new(std::env::var("CARGO").unwrap_or("cargo".into()))
            .arg("generate-lockfile")
            .current_dir(&f.consumer)
            .env("CARGO_HOME", f.tmp.path().join("cargo-home"))
            .output()
            .unwrap();
        assert!(out.status.success());
        git(&f.consumer, &["add", "."]);
        git(&f.consumer, &["commit", "-q", "-m", "init"]);
        f
    }

    fn cmd(&self, program: &str) -> Command {
        let mut c = Command::cargo_bin(program).unwrap();
        c.current_dir(&self.consumer)
            .env("XDG_CONFIG_HOME", self.tmp.path().join("xdg"))
            .env("CARGO_HOME", self.tmp.path().join("cargo-home"));
        c
    }

    fn local_pins(&self, args: &[&str]) -> assert_cmd::assert::Assert {
        self.cmd("cargo-local-pins")
            .args(["local-pins", "--format", "text"])
            .args(args)
            .assert()
    }

    /// Patch `dep` to its checkout.
    fn apply(&self) {
        let search = self.tmp.path().join("search");
        self.local_pins(&["--yes", "--search-path", search.to_str().unwrap()])
            .success();
    }

    /// The pre-tool hook given a shell command run in `cwd`; its stdout.
    fn hook(&self, command: &str, cwd: &std::path::Path) -> String {
        let payload = serde_json::json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": { "command": command },
            "cwd": cwd,
        });
        let out = self
            .cmd("ctxloom-companion-local-pins")
            .current_dir(self.tmp.path())
            .args(["hook", "pre-tool"])
            .write_stdin(payload.to_string())
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        String::from_utf8(out).unwrap()
    }
}

fn denied(stdout: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(stdout).ok()?;
    let out = &v["hookSpecificOutput"];
    (out["permissionDecision"] == "deny").then(|| {
        out["permissionDecisionReason"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    })
}

// ---- check ------------------------------------------------------------------

#[test]
fn test_check_unpatched_project_passes() {
    let f = Fx::new();

    f.local_pins(&["check"]).success();
}

#[test]
fn test_check_patch_active_but_lock_not_staged_passes() {
    let f = Fx::new();
    f.apply();

    // The working tree's lock is patched; the index and HEAD are not.
    f.local_pins(&["check"]).success();
}

#[test]
fn test_check_staged_patched_lock_is_refused() {
    let f = Fx::new();
    f.apply();
    git(&f.consumer, &["add", "Cargo.lock"]);

    f.local_pins(&["check"]).code(48).stderr(
        predicate::str::contains(errmsg::PATCHED_LOCK)
            .and(predicate::str::contains("dep"))
            .and(predicate::str::contains("cargo local-pins clear")),
    );
}

#[test]
fn test_check_committed_patched_lock_is_refused() {
    let f = Fx::new();
    f.apply();
    git(&f.consumer, &["commit", "-q", "-am", "oops"]);

    f.local_pins(&["check"])
        .code(48)
        .stderr(predicate::str::contains(errmsg::PATCHED_LOCK));
}

#[test]
fn test_check_after_clear_passes() {
    let f = Fx::new();
    f.apply();
    git(&f.consumer, &["add", "Cargo.lock"]);
    f.local_pins(&["clear"]).success();
    git(&f.consumer, &["add", "Cargo.lock"]);

    f.local_pins(&["check"]).success();
}

#[test]
fn test_check_reports_json_off_a_terminal() {
    let f = Fx::new();
    f.apply();
    git(&f.consumer, &["add", "Cargo.lock"]);

    let out = f
        .cmd("cargo-local-pins")
        .args(["local-pins", "check", "--format", "json"])
        .assert()
        .code(48)
        .get_output()
        .stdout
        .clone();
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();

    assert_eq!(v["error"]["code"], "local-pins-patched-lock");
}

// ---- the pre-tool hook ------------------------------------------------------

#[test]
fn test_hook_allows_unrelated_commands() {
    let f = Fx::new();
    f.apply();

    assert_eq!(f.hook("cargo build", &f.consumer), "");
}

#[test]
fn test_hook_allows_commit_when_the_lock_is_not_staged() {
    let f = Fx::new();
    f.apply();

    assert_eq!(f.hook("git commit -m wip", &f.consumer), "");
}

#[test]
fn test_hook_denies_commit_all_while_the_lock_is_patched() {
    let f = Fx::new();
    f.apply();

    let reason = denied(&f.hook("git commit -am wip", &f.consumer)).expect("denied");

    assert!(reason.contains("cargo local-pins clear"), "{reason}");
}

#[test]
fn test_hook_denies_commit_with_a_staged_patched_lock() {
    let f = Fx::new();
    f.apply();
    git(&f.consumer, &["add", "Cargo.lock"]);

    assert!(denied(&f.hook("git commit -m wip", &f.consumer)).is_some());
}

#[test]
fn test_hook_denies_push_of_a_committed_patched_lock() {
    let f = Fx::new();
    f.apply();
    git(&f.consumer, &["commit", "-q", "-am", "oops"]);

    assert!(denied(&f.hook("git push", &f.consumer)).is_some());
}

#[test]
fn test_hook_allows_push_while_the_patch_stays_uncommitted() {
    let f = Fx::new();
    f.apply();

    assert_eq!(f.hook("git push", &f.consumer), "");
}

#[test]
fn test_hook_follows_git_dash_c_in_a_chained_command() {
    let f = Fx::new();
    f.apply();
    let cmd = format!(
        "cargo fmt && git -C {} commit -am wip",
        f.consumer.display()
    );

    // The payload's cwd is no project; `-C` names the one committed in.
    assert!(denied(&f.hook(&cmd, f.tmp.path())).is_some());
}

/// A second checkout of the consumer: its working tree is clean however the
/// consumer's is patched.
fn clean_worktree(f: &Fx) -> PathBuf {
    let wt = f.tmp.path().join("wt");
    git(
        &f.consumer,
        &["worktree", "add", "-q", "-b", "other", wt.to_str().unwrap()],
    );
    wt
}

#[test]
fn test_hook_denies_a_commit_after_cd_into_the_patched_checkout() {
    let f = Fx::new();
    f.apply();
    let cmd = format!("cd {} && git commit -qam wip", f.consumer.display());

    // The session's directory is no project; the cd names the one committed in.
    assert!(denied(&f.hook(&cmd, f.tmp.path())).is_some());
}

#[test]
fn test_hook_allows_a_commit_after_cd_into_a_clean_checkout() {
    let f = Fx::new();
    let wt = clean_worktree(&f);
    f.apply();
    let cmd = format!("cd {} && git commit -qam wip", wt.display());

    // The session's checkout is patched; the worktree it commits in is not.
    assert_eq!(f.hook(&cmd, &f.consumer), "");
}

#[test]
fn test_hook_denies_a_commit_inside_an_if_after_cd_into_the_patched_checkout() {
    let f = Fx::new();
    f.apply();
    let cmd = format!(
        "if cd {}; then git commit -qam wip; fi",
        f.consumer.display()
    );

    assert!(denied(&f.hook(&cmd, f.tmp.path())).is_some());
}

#[test]
fn test_hook_with_an_unreadable_payload_allows() {
    let f = Fx::new();

    f.cmd("ctxloom-companion-local-pins")
        .args(["hook", "pre-tool"])
        .write_stdin("not json")
        .assert()
        .success()
        .stdout("");
}

// ---- the loadout declares the hook ------------------------------------------

#[test]
fn test_loadout_declares_the_pre_tool_hook_for_shell_commands() {
    let f = Fx::new();

    let out = f
        .cmd("ctxloom-companion-local-pins")
        .args(["loadout", "--format", "yaml"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let doc = String::from_utf8(out).unwrap();

    assert!(
        doc.contains("    pre_tool:\n")
            && doc.contains("command: ctxloom-companion-local-pins hook pre-tool")
            && doc.contains("tool: shell"),
        "{doc}"
    );
}
