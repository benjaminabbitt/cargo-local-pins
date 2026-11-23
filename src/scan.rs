//! Find git checkouts under the search roots and index them by remote.
//!
//! A checkout is a directory with a `.git` directory or a `.git` file (a
//! worktree or submodule). The walk skips hidden directories (which keeps
//! `~/.cargo` and its git checkouts out), `target` and `node_modules`, and
//! never enters `.git`. It does descend into checkouts, so nested repos are
//! found. Every remote of a checkout is indexed, not only `origin`.

use std::collections::BTreeMap;
use std::path::PathBuf;

/// One local checkout and the remote URLs it was configured with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkout {
    /// Absolute path to the checkout's working tree.
    pub path: PathBuf,
    /// The path relative to the search root it was found under, `/`-separated;
    /// for a root that is itself a checkout, the root's directory name.
    pub label: String,
    /// Remote URLs, as written in the git config.
    pub remotes: Vec<String>,
}

/// Every checkout under `roots`, ordered by path. A checkout reachable from
/// two roots appears once, labelled from the first root that reached it.
pub fn scan(roots: &[PathBuf]) -> Vec<Checkout> {
    let _ = roots;
    todo!()
}

/// Checkouts keyed by the canonical form of each of their remotes.
#[derive(Debug, Default)]
pub struct Index {
    by_remote: BTreeMap<String, Vec<Checkout>>,
}

impl Index {
    pub fn new(checkouts: Vec<Checkout>) -> Self {
        let _ = checkouts;
        todo!()
    }

    /// The checkouts whose remotes include `url`, under any spelling, ordered
    /// by path.
    pub fn lookup(&self, url: &str) -> &[Checkout] {
        let _ = (url, &self.by_remote);
        todo!()
    }
}
