//! Find git checkouts under the search roots and index them by remote.
//!
//! A checkout is a directory with a `.git` directory or a `.git` file (a
//! worktree or submodule). The walk skips hidden directories (which keeps
//! `~/.cargo` and its git checkouts out), `target` and `node_modules`, and
//! never enters `.git`. It does descend into checkouts, so nested repos are
//! found. Every remote of a checkout is indexed, not only `origin`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use tracing::debug;
use walkdir::{DirEntry, WalkDir};

use crate::gitremote::canonical;
use crate::logmsg;

const SKIPPED_DIRS: &[&str] = &["target", "node_modules"];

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
    let mut found: BTreeMap<PathBuf, String> = BTreeMap::new();
    for root in roots {
        let Ok(root) = root.canonicalize() else {
            continue;
        };
        debug!(message = logmsg::SCAN_ROOT, root = %root.display());
        for path in find_checkouts(&root) {
            found.entry(path).or_insert_with_key(|path| {
                let label = label(&root, path);
                debug!(message = logmsg::CHECKOUT_FOUND, label = %label, path = %path.display());
                label
            });
        }
    }
    let found: Vec<(PathBuf, String)> = found.into_iter().collect();
    let remotes = parallel_map(&found, |(path, _)| remotes(path));
    found
        .into_iter()
        .zip(remotes)
        .map(|((path, label), remotes)| Checkout {
            path,
            label,
            remotes,
        })
        .collect()
}

/// Checkout directories under `root` (itself included), walking each of its
/// top-level entries on its own thread (the walk itself drops files and
/// skipped directories).
fn find_checkouts(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    if is_checkout(root) {
        found.push(root.to_path_buf());
    }
    let subdirs: Vec<PathBuf> = WalkDir::new(root)
        .min_depth(1)
        .max_depth(1)
        .follow_links(false)
        .into_iter()
        .flatten()
        .map(DirEntry::into_path)
        .collect();
    let per_subdir = parallel_map(&subdirs, |dir| {
        WalkDir::new(dir)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| !skipped(e))
            .flatten()
            .filter(|e| e.file_type().is_dir() && is_checkout(e.path()))
            .map(DirEntry::into_path)
            .collect::<Vec<_>>()
    });
    found.extend(per_subdir.into_iter().flatten());
    found
}

/// A directory with a `.git` directory, or a `.git` file that is not a
/// submodule's (a submodule's points into its superproject's `modules/`).
fn is_checkout(dir: &Path) -> bool {
    let dot_git = dir.join(".git");
    if dot_git.is_dir() {
        return true;
    }
    match std::fs::read_to_string(&dot_git) {
        Ok(text) => !text
            .trim()
            .trim_start_matches("gitdir:")
            .trim()
            .replace('\\', "/")
            .contains("/modules/"),
        Err(_) => false,
    }
}

/// `f` over `items` on a pool of threads, results in input order. Reading
/// remotes spawns one `git` per checkout, which dominates a large scan.
fn parallel_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let workers = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(items.len().max(1));
    let next = AtomicUsize::new(0);
    let mut results: Vec<(usize, R)> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                s.spawn(|| {
                    let mut out = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(i) else { break out };
                        out.push((i, f(item)));
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("scan worker panicked"))
            .collect()
    });
    results.sort_by_key(|(i, _)| *i);
    results.into_iter().map(|(_, r)| r).collect()
}

/// Hidden directories (including `.git`), `target` and `node_modules`.
pub(crate) fn skipped(entry: &DirEntry) -> bool {
    let name = entry.file_name().to_string_lossy();
    entry.file_type().is_dir() && (name.starts_with('.') || SKIPPED_DIRS.contains(&name.as_ref()))
}

fn label(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    if rel.as_os_str().is_empty() {
        return root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.display().to_string());
    }
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Remote URLs in config order; none when git fails or there are none.
fn remotes(checkout: &Path) -> Vec<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(checkout)
        .args(["config", "--get-regexp", r"^remote\..*\.url$"])
        .output();
    let Ok(out) = out else { return Vec::new() };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| line.split_once(' ').map(|(_, url)| url.to_string()))
        .collect()
}

/// Checkouts keyed by the canonical form of each of their remotes.
#[derive(Debug, Default)]
pub struct Index {
    by_remote: BTreeMap<String, Vec<Checkout>>,
}

impl Index {
    pub fn new(checkouts: Vec<Checkout>) -> Self {
        let mut by_remote: BTreeMap<String, Vec<Checkout>> = BTreeMap::new();
        for checkout in checkouts {
            for key in checkout.remotes.iter().filter_map(|r| canonical(r)) {
                let list = by_remote.entry(key).or_default();
                if !list.iter().any(|c| c.path == checkout.path) {
                    list.push(checkout.clone());
                }
            }
        }
        for list in by_remote.values_mut() {
            list.sort_by(|a, b| a.path.cmp(&b.path));
        }
        Index { by_remote }
    }

    /// The checkouts whose remotes include `url`, under any spelling, ordered
    /// by path.
    pub fn lookup(&self, url: &str) -> &[Checkout] {
        canonical(url)
            .and_then(|key| self.by_remote.get(&key))
            .map_or(&[], Vec::as_slice)
    }
}
