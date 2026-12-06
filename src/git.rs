//! The one place a `git` subprocess is built.
//!
//! Git exports variables that LOCATE a repository into the hooks it runs
//! (`GIT_DIR` first among them), and every one of them overrides `-C`. The
//! verbs run from hooks, against other repositories (the dependency
//! checkouts), so an inherited variable would make each call read the hook's
//! repository instead. Every git call is built here, located only by its
//! directory.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Every variable git reads to find a repository, its work tree, its index or
/// its objects (git(1), "Git Repository" environment variables), and the
/// prefix a hook is run under.
const LOCATING: &[&str] = &[
    "GIT_DIR",
    "GIT_COMMON_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_QUARANTINE_PATH",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_REPLACE_REF_BASE",
    "GIT_SHALLOW_FILE",
    "GIT_NO_REPLACE_OBJECTS",
];

/// `git -C dir`, with no inherited repository-locating variable.
pub(crate) fn git(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir);
    unlocate(cmd)
}

/// `cmd` with the repository-locating variables removed: for a child that
/// runs git itself (cargo fetching a git dependency), which would otherwise
/// fetch into the hook's repository.
pub(crate) fn unlocate(mut cmd: Command) -> Command {
    for var in LOCATING {
        cmd.env_remove(var);
    }
    cmd
}

/// [`git`] for writing to the index the caller's own repository is about to
/// commit. The one variable kept is `GIT_INDEX_FILE`: for `git commit <paths>`
/// or `-a`, git runs pre-commit against a temporary index, and a file added to
/// any other index is not in that commit. Git may hand it relative to the
/// hook's directory, and `-C` would move that, so it is made absolute first.
pub(crate) fn git_staging(dir: &Path) -> Command {
    let mut cmd = git(dir);
    if let Some(index) = inherited_index() {
        cmd.env("GIT_INDEX_FILE", index);
    }
    cmd
}

fn inherited_index() -> Option<PathBuf> {
    let index = PathBuf::from(std::env::var_os("GIT_INDEX_FILE").filter(|v| !v.is_empty())?);
    if index.is_absolute() {
        return Some(index);
    }
    let cwd: OsString = std::env::current_dir().ok()?.into_os_string();
    Some(Path::new(&cwd).join(index))
}
