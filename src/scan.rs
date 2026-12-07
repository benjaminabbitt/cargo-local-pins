//! Find git checkouts under the search roots and index them by remote.
//!
//! A checkout is a directory with a `.git` directory or a `.git` file (a
//! worktree or submodule). The walk skips hidden directories (which keeps
//! `~/.cargo` and its git checkouts out), `target` and `node_modules`, and
//! never enters `.git`. It does descend into checkouts, so nested repos are
//! found. Every remote of a checkout is indexed, not only `origin`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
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

/// How checkouts are looked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Search {
    /// Exactly these roots: the user configured them, or passed
    /// `--search-path`.
    Explicit(Vec<PathBuf>),
    /// No root is set: start at `from` and walk up through its ancestors to
    /// `to` (the user's home, which the walk never leaves).
    WalkUp { from: PathBuf, to: PathBuf },
}

/// Whether the checkouts found so far decide everything a walk up wanted.
pub type Settled<'a> = dyn Fn(&[Checkout]) -> bool + 'a;

/// What a search found, and how far up it went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Walked {
    pub found: Vec<Checkout>,
    /// The highest directory a walk up scanned; `None` for an explicit root
    /// (no walk) or when nothing was wanted.
    pub reached: Option<PathBuf>,
    /// The walk went all the way to its ceiling, so nothing wanted was
    /// stopped short of.
    pub complete: bool,
}

impl Search {
    /// The search for `explicit` roots when there are any, else a walk up
    /// from `start` to `home`. A `start` outside `home` has no bound but
    /// itself, so it is searched alone: the walk never climbs to `/`.
    pub fn plan(explicit: Option<Vec<PathBuf>>, start: &Path, home: &Path) -> Search {
        match explicit {
            Some(roots) => Search::Explicit(roots),
            None => Search::WalkUp {
                from: start.to_path_buf(),
                to: if start.starts_with(home) {
                    home.to_path_buf()
                } else {
                    start.to_path_buf()
                },
            },
        }
    }

    /// Every checkout this search can find: the whole walk, nearest first.
    pub fn scan(&self) -> Vec<Checkout> {
        match self {
            Search::Explicit(roots) => scan(roots),
            Search::WalkUp { from, to } => scan_up(from, to, false, None).found,
        }
    }

    /// The checkouts a command needs. A walk up stops as soon as `settled`
    /// says what it has found decides everything wanted, so a farther
    /// checkout is not seen once it no longer matters; with `nothing_wanted`
    /// it scans nothing. Explicit roots are scanned whole.
    pub fn scan_for(&self, nothing_wanted: bool, settled: &Settled<'_>) -> Walked {
        match self {
            Search::Explicit(roots) => Walked {
                found: scan(roots),
                reached: None,
                complete: true,
            },
            Search::WalkUp { from, to } => scan_up(from, to, nothing_wanted, Some(settled)),
        }
    }
}

/// Whether every key of `wanted` (canonical remote keys) is a remote of some
/// checkout of `found`: the weakest `settled` a walk up can use.
pub fn holds(found: &[Checkout], wanted: &[String]) -> bool {
    wanted.iter().all(|key| {
        found.iter().any(|c| {
            c.remotes
                .iter()
                .any(|r| canonical(r).as_deref() == Some(key))
        })
    })
}

/// Look for checkouts nearest `from` first, one level at a time: `from`'s own
/// subtree, then each ancestor's OTHER children (never the one already
/// scanned), up to and including `to`, never above it. With `settled`, stop
/// as soon as it says the checkouts found so far decide everything wanted;
/// with `None`, go all the way. `nothing_wanted` scans nothing. Labels are
/// relative to `to`, so they do not change with where the walk starts.
pub fn scan_up(
    from: &Path,
    to: &Path,
    nothing_wanted: bool,
    settled: Option<&Settled<'_>>,
) -> Walked {
    let from = from.canonicalize().unwrap_or_else(|_| from.to_path_buf());
    let to = to.canonicalize().unwrap_or_else(|_| to.to_path_buf());
    let mut found: Vec<Checkout> = Vec::new();
    let mut reached = None;
    let relabel = |mut batch: Vec<Checkout>| {
        for c in &mut batch {
            c.label = label(&to, &c.path);
        }
        batch
    };
    let done = |found: &[Checkout]| settled.is_some_and(|f| f(found));
    if nothing_wanted {
        return Walked {
            found,
            reached,
            complete: false,
        };
    }
    found.extend(relabel(scan(std::slice::from_ref(&from))));
    reached = Some(from.clone());
    let mut came_from = from.clone();
    let mut level = from.clone();
    while !done(&found) && level != to {
        let Some(parent) = level.parent().map(Path::to_path_buf) else {
            break;
        };
        if !parent.starts_with(&to) {
            break;
        }
        let mut roots: Vec<PathBuf> = Vec::new();
        if is_checkout(&parent) {
            roots.push(parent.clone());
        }
        let mut children: Vec<PathBuf> = std::fs::read_dir(&parent)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .filter(|p| *p != came_from && !skipped_name(p))
            .collect();
        children.sort();
        roots.extend(children);
        let mut batch = relabel(scan(&roots));
        if is_checkout(&parent) {
            // `scan` of a checkout root walks all of it; the ancestor's own
            // subtree below `came_from` is already in `found`.
            batch.retain(|c| !found.iter().any(|f| f.path == c.path));
        }
        found.extend(batch);
        reached = Some(parent.clone());
        came_from = parent.clone();
        level = parent;
    }
    let complete = level == to || !done(&found);
    Walked {
        found,
        reached,
        complete,
    }
}

/// A hidden directory, `target` or `node_modules`, by its name.
fn skipped_name(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy());
    name.is_some_and(|n| n.starts_with('.') || SKIPPED_DIRS.contains(&n.as_ref()))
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
pub(crate) fn remotes(checkout: &Path) -> Vec<String> {
    let out = crate::git::git(checkout)
        .args(["config", "--get-regexp", r"^remote\..*\.url$"])
        .output();
    let Ok(out) = out else { return Vec::new() };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| line.split_once(' ').map(|(_, url)| url.to_string()))
        .collect()
}

/// The branch checked out at `dir`, `None` when HEAD is detached or `dir` is
/// no checkout.
pub fn branch_of(dir: &Path) -> Option<String> {
    let out = crate::git::git(dir)
        .args(["symbolic-ref", "--short", "-q", "HEAD"])
        .output()
        .ok()?;
    let branch = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !branch.is_empty()).then_some(branch)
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
