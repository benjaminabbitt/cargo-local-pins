mod common;

use common::{git, repo};
use local_pins::scan::{Index, scan};
use std::fs;
use tempfile::TempDir;

#[test]
fn test_scan_finds_checkout_with_its_remote() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().to_path_buf();
    repo(
        &root.join("proj"),
        &[("origin", "https://github.com/o/proj.git")],
    );

    let found = scan(std::slice::from_ref(&root));

    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path, root.join("proj"));
    assert_eq!(found[0].label, "proj");
    assert_eq!(
        found[0].remotes,
        vec!["https://github.com/o/proj.git".to_string()]
    );
}

#[test]
fn test_scan_label_is_path_relative_to_root() {
    let tmp = TempDir::new().unwrap();
    repo(
        &tmp.path().join("work/a/proj"),
        &[("origin", "https://x.example/p")],
    );

    let found = scan(&[tmp.path().to_path_buf()]);

    assert_eq!(found[0].label, "work/a/proj");
}

#[test]
fn test_scan_root_that_is_a_checkout_is_labelled_by_its_name() {
    let tmp = TempDir::new().unwrap();
    let root = repo(
        &tmp.path().join("solo"),
        &[("origin", "https://x.example/s")],
    );

    let found = scan(&[root]);

    assert_eq!(found[0].label, "solo");
}

#[test]
fn test_scan_indexes_every_remote() {
    let tmp = TempDir::new().unwrap();
    repo(
        &tmp.path().join("fork"),
        &[
            ("origin", "https://github.com/me/r"),
            ("upstream", "https://github.com/them/r"),
        ],
    );

    let found = scan(&[tmp.path().to_path_buf()]);

    assert_eq!(found[0].remotes.len(), 2);
}

#[test]
fn test_scan_finds_worktrees_as_separate_checkouts() {
    let tmp = TempDir::new().unwrap();
    let main = repo(
        &tmp.path().join("r"),
        &[("origin", "https://github.com/o/r")],
    );
    fs::write(main.join("f"), "x").unwrap();
    git(&main, &["add", "f"]);
    git(&main, &["commit", "-q", "-m", "c"]);
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            tmp.path().join("r-wt").to_str().unwrap(),
        ],
    );

    let found = scan(&[tmp.path().to_path_buf()]);

    let labels: Vec<_> = found.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels, vec!["r", "r-wt"]);
    assert_eq!(found[1].remotes, vec!["https://github.com/o/r".to_string()]);
}

#[test]
fn test_scan_skips_hidden_target_and_node_modules() {
    let tmp = TempDir::new().unwrap();
    for skipped in [".cargo/git/checkouts/x", "p/target/x", "p/node_modules/x"] {
        repo(
            &tmp.path().join(skipped),
            &[("origin", "https://x.example/skip")],
        );
    }

    let found = scan(&[tmp.path().to_path_buf()]);

    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn test_scan_descends_into_checkouts_for_nested_repos() {
    let tmp = TempDir::new().unwrap();
    repo(
        &tmp.path().join("outer"),
        &[("origin", "https://x.example/outer")],
    );
    repo(
        &tmp.path().join("outer/vendor/inner"),
        &[("origin", "https://x.example/inner")],
    );

    let found = scan(&[tmp.path().to_path_buf()]);

    let labels: Vec<_> = found.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels, vec!["outer", "outer/vendor/inner"]);
}

#[test]
fn test_scan_overlapping_roots_report_a_checkout_once() {
    let tmp = TempDir::new().unwrap();
    repo(
        &tmp.path().join("a/r"),
        &[("origin", "https://x.example/r")],
    );

    let found = scan(&[tmp.path().to_path_buf(), tmp.path().join("a")]);

    assert_eq!(found.len(), 1);
}

#[test]
fn test_scan_missing_root_is_skipped() {
    let tmp = TempDir::new().unwrap();

    let found = scan(&[tmp.path().join("nope")]);

    assert!(found.is_empty());
}

#[test]
fn test_index_lookup_matches_any_spelling() {
    let tmp = TempDir::new().unwrap();
    repo(
        &tmp.path().join("r"),
        &[("origin", "git@github.com:O/R.git")],
    );
    let index = Index::new(scan(&[tmp.path().to_path_buf()]));

    let hits = index.lookup("https://github.com/o/r");

    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].label, "r");
}

#[test]
fn test_index_lookup_returns_all_checkouts_of_a_repo() {
    let tmp = TempDir::new().unwrap();
    repo(
        &tmp.path().join("r1"),
        &[("origin", "https://github.com/o/r")],
    );
    repo(
        &tmp.path().join("r2"),
        &[("upstream", "https://github.com/o/r.git")],
    );
    repo(
        &tmp.path().join("other"),
        &[("origin", "https://github.com/o/other")],
    );
    let index = Index::new(scan(&[tmp.path().to_path_buf()]));

    let labels: Vec<_> = index
        .lookup("https://github.com/o/r")
        .iter()
        .map(|c| c.label.clone())
        .collect();

    assert_eq!(labels, vec!["r1", "r2"]);
}

#[test]
fn test_index_lookup_unknown_remote_is_empty() {
    let index = Index::new(vec![]);

    assert!(index.lookup("https://github.com/o/r").is_empty());
}

#[test]
fn test_scan_skips_submodule_checkouts_but_keeps_worktrees() {
    let tmp = TempDir::new().unwrap();
    let outer = repo(
        &tmp.path().join("outer"),
        &[("origin", "https://x.example/outer")],
    );
    // A submodule's .git is a file pointing into the superproject's modules/.
    let sub = outer.join("vendor/lib");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join(".git"), "gitdir: ../../.git/modules/vendor/lib\n").unwrap();
    // A worktree's .git is a file pointing into the main repo's worktrees/.
    let wt = tmp.path().join("outer-wt");
    fs::create_dir_all(&wt).unwrap();
    fs::write(
        wt.join(".git"),
        format!("gitdir: {}/.git/worktrees/outer-wt\n", outer.display()),
    )
    .unwrap();

    let found = scan(&[tmp.path().to_path_buf()]);

    let labels: Vec<_> = found.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels, vec!["outer", "outer-wt"]);
}

// ---- the walk up from the working directory --------------------------------

use local_pins::scan::{Search, Walked, holds, scan_up};

/// A fake home with checkouts at three distances from `home/ws/ctxloom/app`,
/// and one outside the home.
fn walk_fixture() -> (TempDir, std::path::PathBuf, std::path::PathBuf) {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let remote = |n: &str| format!("https://x.example/{n}");
    repo(&home.join("ws/ctxloom/app"), &[("origin", &remote("app"))]);
    repo(
        &home.join("ws/ctxloom/sibling"),
        &[("origin", &remote("sib"))],
    );
    repo(
        &home.join("ws/worktrees/far"),
        &[("origin", &remote("far"))],
    );
    repo(&home.join("elsewhere"), &[("origin", &remote("else"))]);
    repo(&tmp.path().join("outside"), &[("origin", &remote("out"))]);
    let start = home.join("ws/ctxloom/app");
    (tmp, home, start)
}

fn key(name: &str) -> String {
    format!("x.example/{name}")
}

fn labels(w: &Walked) -> Vec<&str> {
    w.found.iter().map(|c| c.label.as_str()).collect()
}

#[test]
fn test_a_full_walk_finds_siblings_before_cousins_nearest_first() {
    let (_tmp, home, start) = walk_fixture();

    let walked = scan_up(&start, &home, false, None);

    assert_eq!(
        labels(&walked),
        [
            "ws/ctxloom/app",
            "ws/ctxloom/sibling",
            "ws/worktrees/far",
            "elsewhere"
        ]
    );
    assert!(walked.complete);
}

#[test]
fn test_a_sibling_is_found_without_scanning_the_rest() {
    let (_tmp, home, start) = walk_fixture();

    let walked = scan_up(&start, &home, false, Some(&|f| holds(f, &[key("sib")])));

    assert!(labels(&walked).contains(&"ws/ctxloom/sibling"));
    assert!(!labels(&walked).contains(&"ws/worktrees/far"), "{walked:?}");
    assert!(!labels(&walked).contains(&"elsewhere"), "{walked:?}");
    assert_eq!(walked.reached, Some(home.join("ws/ctxloom")));
    assert!(!walked.complete);
}

#[test]
fn test_the_walk_stops_as_soon_as_every_target_has_a_candidate() {
    let (_tmp, home, start) = walk_fixture();

    let walked = scan_up(
        &start,
        &home,
        false,
        Some(&|f| holds(f, &[key("sib"), key("far")])),
    );

    assert_eq!(walked.reached, Some(home.join("ws")));
    assert!(labels(&walked).contains(&"ws/worktrees/far"));
    assert!(!labels(&walked).contains(&"elsewhere"), "{walked:?}");
}

#[test]
fn test_a_dependency_found_only_at_a_higher_ancestor_is_reached() {
    let (_tmp, home, start) = walk_fixture();

    let walked = scan_up(&start, &home, false, Some(&|f| holds(f, &[key("else")])));

    assert!(labels(&walked).contains(&"elsewhere"), "{walked:?}");
    assert_eq!(walked.reached, Some(home.clone()));
}

#[test]
fn test_the_walk_stops_at_the_home_and_never_looks_above_it() {
    let (tmp, home, start) = walk_fixture();

    let walked = scan_up(&start, &home, false, Some(&|f| holds(f, &[key("out")])));

    assert!(walked.found.iter().all(|c| c.path.starts_with(&home)));
    assert!(!labels(&walked).iter().any(|l| l.contains("outside")));
    assert_eq!(walked.reached, Some(home.clone()));
    assert!(walked.complete, "went as far as it may and found nothing");
    assert!(tmp.path().join("outside").exists());
}

#[test]
fn test_a_farther_duplicate_is_not_seen_once_a_nearer_candidate_is_found() {
    let (_tmp, home, start) = walk_fixture();
    repo(
        &home.join("ws/worktrees/sib-again"),
        &[("origin", "https://x.example/sib")],
    );

    let walked = scan_up(&start, &home, false, Some(&|f| holds(f, &[key("sib")])));

    let sibs: Vec<_> = labels(&walked)
        .into_iter()
        .filter(|l| l.contains("sib"))
        .collect();
    assert_eq!(sibs, ["ws/ctxloom/sibling"]);
}

#[test]
fn test_nothing_wanted_scans_nothing() {
    let (_tmp, home, start) = walk_fixture();

    let walked = scan_up(&start, &home, true, None);

    assert!(walked.found.is_empty());
    assert_eq!(walked.reached, None);
}

#[test]
fn test_walk_labels_do_not_depend_on_where_it_starts() {
    let (_tmp, home, _) = walk_fixture();

    let from_far = scan_up(&home.join("ws/worktrees/far"), &home, false, None);
    let from_app = scan_up(&home.join("ws/ctxloom/app"), &home, false, None);

    let mut a: Vec<_> = labels(&from_far).into_iter().map(String::from).collect();
    let mut b: Vec<_> = labels(&from_app).into_iter().map(String::from).collect();
    a.sort();
    b.sort();
    assert_eq!(a, b);
    assert_eq!(from_far.found[0].label, "ws/worktrees/far");
}

#[test]
fn test_search_plan_explicit_roots_override_the_walk() {
    let (_tmp, home, start) = walk_fixture();
    let root = home.join("ws/worktrees");

    let plan = Search::plan(Some(vec![root.clone()]), &start, &home);

    assert_eq!(plan, Search::Explicit(vec![root.clone()]));
    let labels: Vec<_> = plan.scan().into_iter().map(|c| c.label).collect();
    assert_eq!(labels, ["far"]);
}

#[test]
fn test_search_plan_without_roots_walks_from_the_start_to_the_home() {
    let (_tmp, home, start) = walk_fixture();

    let plan = Search::plan(None, &start, &home);

    assert_eq!(
        plan,
        Search::WalkUp {
            from: start.clone(),
            to: home.clone()
        }
    );
}

#[test]
fn test_search_plan_from_outside_the_home_searches_the_start_alone() {
    let (tmp, home, _) = walk_fixture();
    let start = tmp.path().join("outside");

    let plan = Search::plan(None, &start, &home);

    assert_eq!(
        plan,
        Search::WalkUp {
            from: start.clone(),
            to: start.clone()
        }
    );
    assert_eq!(plan.scan().len(), 1);
}
