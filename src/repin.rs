//! `repin`: move a project's pinned `rev`s to a local checkout's HEAD.
//!
//! This module holds the parts that need no cargo: rewriting the revs in a
//! manifest and judging a dependency checkout. The verb itself is in `cli`.

/// One pin moved: the package, and its rev before and after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub package: String,
    pub old: String,
    pub new: String,
}

/// `manifest` with the `rev` of every git dependency whose URL `newrev`
/// names a rev for (given the pin it would replace), and the pins moved. Every dependency table is read:
/// `[dependencies]`, `[dev-dependencies]`, `[build-dependencies]`, each
/// `[target.*]` one, and `[workspace.dependencies]`, in inline or table
/// form. A git dependency with no `rev` (a branch or tag) is left alone, as
/// is one already at the new rev. Everything else in the text, comments and
/// spacing included, is kept.
pub fn rewrite_revs(
    manifest: &str,
    newrev: impl Fn(&str, &str) -> Option<String>,
) -> Result<(String, Vec<Change>), toml_edit::TomlError> {
    let mut doc: toml_edit::DocumentMut = manifest.parse()?;
    let mut changes = Vec::new();
    let mut tables: Vec<&mut dyn toml_edit::TableLike> = Vec::new();
    let root = doc.as_table_mut();
    for (key, item) in root.iter_mut() {
        match key.get() {
            "dependencies" | "dev-dependencies" | "build-dependencies" => {
                tables.extend(item.as_table_like_mut());
            }
            "workspace" => {
                let deps = item
                    .as_table_like_mut()
                    .and_then(|w| w.get_mut("dependencies"))
                    .and_then(|d| d.as_table_like_mut());
                tables.extend(deps);
            }
            "target" => {
                for (_, target) in item
                    .as_table_like_mut()
                    .into_iter()
                    .flat_map(|t| t.iter_mut())
                {
                    let Some(target) = target.as_table_like_mut() else {
                        continue;
                    };
                    for (key, item) in target.iter_mut() {
                        if matches!(
                            key.get(),
                            "dependencies" | "dev-dependencies" | "build-dependencies"
                        ) {
                            tables.extend(item.as_table_like_mut());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    for table in tables {
        for (name, dep) in table.iter_mut() {
            let Some(dep) = dep.as_table_like_mut() else {
                continue;
            };
            let Some(url) = dep.get("git").and_then(|g| g.as_str()) else {
                continue;
            };
            let url = url.to_string();
            let Some(rev) = dep.get_mut("rev") else {
                continue;
            };
            let Some(old) = rev.as_str().map(str::to_string) else {
                continue;
            };
            let Some(new) = newrev(&url, &old) else {
                continue;
            };
            if old == new {
                continue;
            }
            let decor = rev.as_value().map(|v| v.decor().clone());
            let mut value = toml_edit::Value::from(new.as_str());
            if let Some(decor) = decor {
                *value.decor_mut() = decor;
            }
            *rev = toml_edit::Item::Value(value);
            let package = dep
                .get("package")
                .and_then(|p| p.as_str())
                .unwrap_or(name.get())
                .to_string();
            changes.push(Change { package, old, new });
        }
    }
    Ok((doc.to_string(), changes))
}

use std::path::Path;

use crate::gitremote::canonical;

/// Why a dependency checkout cannot be pinned to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// Tracked files have uncommitted changes.
    Dirty,
    /// HEAD is not on a branch.
    Detached,
    /// HEAD and the remote's default branch each have commits the other lacks.
    Diverged { upstream: String, tip: String },
}

/// Whether a checkout's HEAD is on its remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pushed {
    Yes,
    /// Ahead of the remote's default branch by `ahead` commits.
    No {
        upstream: String,
        ahead: usize,
    },
    /// No remote of the checkout is the dependency's, or its default branch
    /// is not known here: nothing says HEAD is pushed.
    Unknown,
}

/// What a dependency checkout is: the rev to pin, what forbids pinning it,
/// and whether the remote has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspection {
    pub head: String,
    pub problems: Vec<Problem>,
    pub pushed: Pushed,
}

/// Look at the checkout at `path`, whose dependency is fetched from `url`.
/// Reads only what git already has: nothing is fetched, so "pushed" is as of
/// the last fetch.
pub fn inspect(path: &Path, url: &str) -> Inspection {
    let head = git(path, &["rev-parse", "HEAD"]).unwrap_or_default();
    let mut problems = Vec::new();
    if git(path, &["status", "--porcelain", "-uno"]).is_some_and(|s| !s.is_empty()) {
        problems.push(Problem::Dirty);
    }
    if git(path, &["symbolic-ref", "-q", "HEAD"]).is_none() {
        problems.push(Problem::Detached);
    }
    let pushed = match upstream(path, url) {
        None => Pushed::Unknown,
        Some((name, tip)) => {
            let is_ancestor =
                |a: &str, b: &str| git_ok(path, &["merge-base", "--is-ancestor", a, b]);
            if tip == head || is_ancestor(&head, &tip) {
                Pushed::Yes
            } else if is_ancestor(&tip, &head) {
                let ahead = git(path, &["rev-list", "--count", &format!("{tip}..{head}")])
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0);
                Pushed::No {
                    upstream: name,
                    ahead,
                }
            } else {
                problems.push(Problem::Diverged {
                    upstream: name,
                    tip,
                });
                Pushed::Yes
            }
        }
    };
    Inspection {
        head,
        problems,
        pushed,
    }
}

/// Whether `head`, the checkout's HEAD, is a strict ancestor of `pin`: the
/// checkout has not caught up with a pin made from a newer one. False when
/// the checkout lacks the pin's commit, where ancestry cannot be told.
pub fn is_behind(path: &Path, head: &str, pin: &str) -> bool {
    let is_ancestor = |a: &str, b: &str| git_ok(path, &["merge-base", "--is-ancestor", a, b]);
    is_ancestor(head, pin) && !is_ancestor(pin, head)
}

/// The remote branch HEAD is judged against: the default branch of the
/// remote whose URL is the dependency's, as `remote/branch` and its tip.
fn upstream(path: &Path, url: &str) -> Option<(String, String)> {
    let key = canonical(url)?;
    let urls = git(path, &["config", "--get-regexp", r"^remote\..*\.url$"])?;
    let remote = urls.lines().find_map(|line| {
        let (name, value) = line.split_once(' ')?;
        let name = name.strip_prefix("remote.")?.strip_suffix(".url")?;
        (canonical(value)? == key).then(|| name.to_string())
    })?;
    let head_ref = format!("refs/remotes/{remote}/HEAD");
    let branch = git(path, &["symbolic-ref", "-q", "--short", &head_ref]).or_else(|| {
        ["main", "master"].iter().find_map(|b| {
            let candidate = format!("{remote}/{b}");
            git(
                path,
                &[
                    "rev-parse",
                    "-q",
                    "--verify",
                    &format!("refs/remotes/{candidate}"),
                ],
            )
            .map(|_| candidate)
        })
    })?;
    let tip = git(
        path,
        &[
            "rev-parse",
            "-q",
            "--verify",
            &format!("refs/remotes/{branch}"),
        ],
    )?;
    Some((branch, tip))
}

/// A git command's trimmed stdout, or None when it fails.
fn git(path: &Path, args: &[&str]) -> Option<String> {
    let out = crate::git::git(path).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn git_ok(path: &Path, args: &[&str]) -> bool {
    git(path, args).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "1111111111111111111111111111111111111111";
    const NEW: &str = "2222222222222222222222222222222222222222";
    const URL: &str = "https://github.com/o/lib";

    fn to_new(url: &str, _pin: &str) -> Option<String> {
        (crate::gitremote::canonical(url) == crate::gitremote::canonical(URL))
            .then(|| NEW.to_string())
    }

    fn change(package: &str) -> Change {
        Change {
            package: package.into(),
            old: OLD.into(),
            new: NEW.into(),
        }
    }

    #[test]
    fn test_rewrite_moves_an_inline_dependency() {
        let text = format!("[dependencies]\nfoo = {{ git = \"{URL}\", rev = \"{OLD}\" }}\n");

        let (out, changes) = rewrite_revs(&text, to_new).unwrap();

        assert_eq!(out, text.replace(OLD, NEW));
        assert_eq!(changes, vec![change("foo")]);
    }

    #[test]
    fn test_rewrite_moves_a_table_form_dependency() {
        let text = format!("[dependencies.foo]\ngit = \"{URL}\"\nrev = \"{OLD}\"\n");

        let (out, changes) = rewrite_revs(&text, to_new).unwrap();

        assert_eq!(out, text.replace(OLD, NEW));
        assert_eq!(changes, vec![change("foo")]);
    }

    #[test]
    fn test_rewrite_reaches_every_dependency_table() {
        let dep = format!("{{ git = \"{URL}\", rev = \"{OLD}\" }}");
        let text = format!(
            "[dependencies]\na = {dep}\n[dev-dependencies]\nb = {dep}\n[build-dependencies]\nc = {dep}\n\
             [target.'cfg(unix)'.dependencies]\nd = {dep}\n[workspace.dependencies]\ne = {dep}\n"
        );

        let (out, changes) = rewrite_revs(&text, to_new).unwrap();

        assert!(!out.contains(OLD), "{out}");
        assert_eq!(out.matches(NEW).count(), 5, "{out}");
        let names: Vec<&str> = changes.iter().map(|c| c.package.as_str()).collect();
        assert_eq!(names, ["a", "b", "c", "d", "e"]);
    }

    #[test]
    fn test_rewrite_names_the_package_not_the_rename() {
        let text = format!(
            "[dependencies]\nalias = {{ package = \"real\", git = \"{URL}\", rev = \"{OLD}\" }}\n"
        );

        let (_, changes) = rewrite_revs(&text, to_new).unwrap();

        assert_eq!(changes, vec![change("real")]);
    }

    #[test]
    fn test_rewrite_leaves_other_urls_branches_and_current_pins_alone() {
        let text = format!(
            "[dependencies]\n\
             other = {{ git = \"https://github.com/o/other\", rev = \"{OLD}\" }}\n\
             tracked = {{ git = \"{URL}\", branch = \"main\" }}\n\
             current = {{ git = \"{URL}\", rev = \"{NEW}\" }}\n\
             path = {{ path = \"../p\" }}\n\
             plain = \"1\"\n"
        );

        let (out, changes) = rewrite_revs(&text, to_new).unwrap();

        assert_eq!(out, text);
        assert!(changes.is_empty(), "{changes:?}");
    }

    #[test]
    fn test_rewrite_matches_a_url_spelled_differently() {
        let text = format!("[dependencies]\nfoo = {{ git = \"{URL}.git\", rev = \"{OLD}\" }}\n");

        let (_, changes) = rewrite_revs(&text, to_new).unwrap();

        assert_eq!(changes, vec![change("foo")]);
    }

    #[test]
    fn test_rewrite_keeps_comments_and_spacing() {
        let text = format!(
            "# top\n[package]\nname = \"x\"\n\n[dependencies]\n\
             foo   =   {{ git = \"{URL}\",  rev = \"{OLD}\" }}   # pinned\n"
        );

        let (out, _) = rewrite_revs(&text, to_new).unwrap();

        assert_eq!(out, text.replace(OLD, NEW));
    }

    #[test]
    fn test_rewrite_unparsable_manifest_is_an_error() {
        assert!(rewrite_revs("[dependencies\n", to_new).is_err());
    }

    // ---- inspecting a checkout ------------------------------------------------

    use std::fs;
    use tempfile::TempDir;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn commit(dir: &Path, file: &str) -> String {
        fs::write(dir.join(file), file).unwrap();
        git(dir, &["add", file]);
        git(dir, &["commit", "-q", "-m", file]);
        git(dir, &["rev-parse", "HEAD"])
    }

    /// An upstream repo with one commit, and a clone of it.
    fn pair() -> (TempDir, std::path::PathBuf, std::path::PathBuf, String) {
        let tmp = TempDir::new().unwrap();
        let up = tmp.path().join("up");
        fs::create_dir(&up).unwrap();
        git(&up, &["init", "-q", "-b", "main"]);
        commit(&up, "a");
        let url = format!("file://{}", up.display());
        let co = tmp.path().join("co");
        git(tmp.path(), &["clone", "-q", &url, co.to_str().unwrap()]);
        (tmp, up, co, url)
    }

    #[test]
    fn test_inspect_a_clean_pushed_checkout() {
        let (_t, _, co, url) = pair();

        let got = inspect(&co, &url);

        assert_eq!(got.head, git(&co, &["rev-parse", "HEAD"]));
        assert!(got.problems.is_empty(), "{got:?}");
        assert_eq!(got.pushed, Pushed::Yes);
    }

    #[test]
    fn test_inspect_edited_tracked_file_is_dirty_but_untracked_is_not() {
        let (_t, _, co, url) = pair();
        fs::write(co.join("untracked"), "x").unwrap();
        assert!(inspect(&co, &url).problems.is_empty());

        fs::write(co.join("a"), "changed").unwrap();

        assert_eq!(inspect(&co, &url).problems, vec![Problem::Dirty]);
    }

    #[test]
    fn test_inspect_detached_head() {
        let (_t, _, co, url) = pair();
        git(&co, &["checkout", "-q", "--detach"]);

        assert_eq!(inspect(&co, &url).problems, vec![Problem::Detached]);
    }

    #[test]
    fn test_inspect_unpushed_head_counts_the_commits_ahead() {
        let (_t, _, co, url) = pair();
        commit(&co, "b");
        commit(&co, "c");

        let got = inspect(&co, &url);

        assert!(got.problems.is_empty(), "{got:?}");
        assert_eq!(
            got.pushed,
            Pushed::No {
                upstream: "origin/main".into(),
                ahead: 2
            }
        );
    }

    #[test]
    fn test_inspect_behind_the_remote_is_pushed() {
        let (_t, up, co, url) = pair();
        commit(&up, "b");
        git(&co, &["fetch", "-q", "origin"]);

        let got = inspect(&co, &url);

        assert_eq!(got.head, git(&co, &["rev-parse", "HEAD"]));
        assert!(got.problems.is_empty(), "{got:?}");
        assert_eq!(got.pushed, Pushed::Yes);
    }

    #[test]
    fn test_inspect_diverged_from_the_remote() {
        let (_t, up, co, url) = pair();
        let tip = commit(&up, "remote-side");
        commit(&co, "local-side");
        git(&co, &["fetch", "-q", "origin"]);

        let got = inspect(&co, &url);

        assert_eq!(
            got.problems,
            vec![Problem::Diverged {
                upstream: "origin/main".into(),
                tip
            }]
        );
    }

    #[test]
    fn test_inspect_a_remote_that_is_not_the_dependencys_is_unknown() {
        let (_t, _, co, _) = pair();

        let got = inspect(&co, "https://github.com/o/elsewhere");

        assert_eq!(got.pushed, Pushed::Unknown);
    }

    #[test]
    fn test_inspect_finds_the_remote_by_url_whatever_its_name() {
        let (_t, _, co, url) = pair();
        git(&co, &["remote", "rename", "origin", "up.stream"]);
        commit(&co, "b");

        let got = inspect(&co, &url);

        assert_eq!(
            got.pushed,
            Pushed::No {
                upstream: "up.stream/main".into(),
                ahead: 1
            }
        );
    }
}
