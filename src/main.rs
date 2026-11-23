//! `cargo local-pins`: patch this project's pinned git dependencies with local
//! checkouts found on the search path.
//!
//! ```text
//! cargo local-pins [--search-path DIR]... [--pick [CRATE=]LABEL]... [--yes] [--dry-run]
//! cargo local-pins scan  [--search-path DIR]...
//! cargo local-pins clear
//! ```

use std::collections::BTreeMap;
use std::fs;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use clap::{Args, Parser, Subcommand};
use tracing::info;

use local_pins::cargo_config::{self, PATCH_FILE};
use local_pins::deps::{GitDep, git_deps};
use local_pins::gitremote::canonical;
use local_pins::locate::find_package;
use local_pins::render::{Patch, render};
use local_pins::scan::{Checkout, Index, scan};
use local_pins::select::{Selection, picks, select};
use local_pins::{config, errmsg, gitignore, logmsg};

const SUBCOMMAND: &str = "local-pins";
const UNUSED_PATCH_WARNING: &str = "was not used in the crate graph";

#[derive(Parser)]
#[command(name = "cargo", bin_name = "cargo")]
enum Cargo {
    /// Patch pinned git dependencies with local checkouts
    #[command(name = SUBCOMMAND, version, args_conflicts_with_subcommands = true)]
    LocalPins(Cli),
}

#[derive(Args)]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
    #[command(flatten)]
    apply: ApplyArgs,
}

#[derive(Subcommand)]
enum Cmd {
    /// List the checkouts on the search path: label, path, remote
    Scan {
        #[command(flatten)]
        search: SearchArgs,
    },
    /// Remove the generated patch file
    Clear,
}

#[derive(Args)]
struct SearchArgs {
    /// Directory to search for checkouts (repeatable; replaces the configured search path)
    #[arg(long = "search-path", value_name = "DIR")]
    search_paths: Vec<PathBuf>,
}

#[derive(Args)]
struct ApplyArgs {
    #[command(flatten)]
    search: SearchArgs,
    /// Choose among several checkouts: LABEL, or CRATE=LABEL for one crate (repeatable)
    #[arg(long, value_name = "[CRATE=]LABEL")]
    pick: Vec<String>,
    /// Write without asking
    #[arg(long, short)]
    yes: bool,
    /// Print what would be written and write nothing
    #[arg(long)]
    dry_run: bool,
}

struct Fail(String);

impl<E: std::fmt::Display> From<E> for Fail {
    fn from(e: E) -> Self {
        Fail(e.to_string())
    }
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    // `cargo local-pins ...` runs `cargo-local-pins local-pins ...`; accept a
    // direct `cargo-local-pins ...` too.
    let mut args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some(SUBCOMMAND) {
        args.insert(1, SUBCOMMAND.into());
    }
    let Cargo::LocalPins(cli) = Cargo::parse_from(args);
    let result = match cli.command {
        Some(Cmd::Scan { search }) => run_scan(&search),
        Some(Cmd::Clear) => run_clear(),
        None => run_apply(&cli.apply),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Fail(msg)) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

// ---- cargo -----------------------------------------------------------------

fn cargo() -> Command {
    Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

/// The workspace root: where `.cargo/` and `.gitignore` go.
fn workspace_root() -> Result<PathBuf, Fail> {
    let out = cargo()
        .args(["locate-project", "--workspace", "--message-format", "plain"])
        .output()?;
    if !out.status.success() {
        return Err(Fail(format!(
            "{}: {}",
            errmsg::NOT_A_CARGO_PROJECT,
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let manifest = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    Ok(manifest.parent().unwrap_or(Path::new(".")).to_path_buf())
}

struct Metadata {
    json: String,
    stderr: String,
}

fn metadata() -> Result<Metadata, Fail> {
    let out = cargo()
        .args(["metadata", "--format-version", "1"])
        .output()?;
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() {
        return Err(Fail(format!(
            "{}: {}",
            errmsg::CARGO_METADATA_FAILED,
            stderr.trim()
        )));
    }
    Ok(Metadata {
        json: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr,
    })
}

/// Metadata as the project resolves without our patch file, which is moved
/// aside for the call and put back afterwards.
fn unpatched_metadata(patch_file: &Path) -> Result<Metadata, Fail> {
    let aside = patch_file.with_extension("toml.aside");
    let moved = patch_file.exists();
    if moved {
        fs::rename(patch_file, &aside)?;
    }
    let result = metadata();
    if moved {
        fs::rename(&aside, patch_file)?;
    }
    result
}

// ---- search path -----------------------------------------------------------

fn search_paths(args: &SearchArgs) -> Result<Vec<PathBuf>, Fail> {
    if !args.search_paths.is_empty() {
        return Ok(args.search_paths.clone());
    }
    let home = config::real_home();
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let path = config::config_path(&home, xdg.as_deref());
    let text = fs::read_to_string(&path).ok();
    Ok(config::parse(text.as_deref(), &home)?.search_paths)
}

// ---- scan ------------------------------------------------------------------

fn run_scan(search: &SearchArgs) -> Result<(), Fail> {
    for c in scan(&search_paths(search)?) {
        for remote in &c.remotes {
            println!("{}\t{}\t{remote}", c.label, c.path.display());
        }
    }
    Ok(())
}

// ---- clear -----------------------------------------------------------------

fn run_clear() -> Result<(), Fail> {
    let patch_file = workspace_root()?.join(".cargo").join(PATCH_FILE);
    if patch_file.exists() {
        fs::remove_file(&patch_file)?;
        println!("removed {}", patch_file.display());
    } else {
        println!("no patch file at {}", patch_file.display());
    }
    Ok(())
}

// ---- apply -----------------------------------------------------------------

/// Parsed `--pick` values.
struct Picks {
    global: Vec<String>,
    by_crate: BTreeMap<String, String>,
}

impl Picks {
    fn new(raw: &[String]) -> Self {
        let mut picks = Picks {
            global: Vec::new(),
            by_crate: BTreeMap::new(),
        };
        for p in raw {
            match p.split_once('=') {
                Some((name, label)) => {
                    picks.by_crate.insert(name.to_string(), label.to_string());
                }
                None => picks.global.push(p.clone()),
            }
        }
        picks
    }

    /// The pick that decides for `dep` among `candidates`: its own, else the
    /// first global pick naming one of them. A global pick only applies when
    /// there is a choice to make; with no match it is reported as unknown.
    fn for_dep(&self, dep: &GitDep, candidates: &[Checkout]) -> Option<String> {
        if let Some(own) = self.by_crate.get(&dep.name) {
            return Some(own.clone());
        }
        if candidates.len() < 2 || self.global.is_empty() {
            return None;
        }
        let matching = self
            .global
            .iter()
            .find(|p| candidates.iter().any(|c| picks(&c.label, p)));
        Some(matching.unwrap_or(&self.global[0]).clone())
    }
}

enum Outcome {
    Patched(Patch, String),
    NoCheckout,
    NotInCheckout(String),
}

fn run_apply(args: &ApplyArgs) -> Result<(), Fail> {
    let root = workspace_root()?;
    let cargo_dir = root.join(".cargo");
    let patch_file = cargo_dir.join(PATCH_FILE);
    let deps = git_deps(&unpatched_metadata(&patch_file)?.json)?;
    if deps.is_empty() {
        println!("no git dependencies: nothing to patch");
        return Ok(());
    }
    let index = Index::new(scan(&search_paths(&args.search)?));
    let picks = Picks::new(&args.pick);
    let interactive = std::io::stdin().is_terminal();

    // One choice per repository, reused for each of its crates.
    let mut chosen: BTreeMap<String, Checkout> = BTreeMap::new();
    let mut outcomes = Vec::new();
    let mut problems = Vec::new();
    for dep in &deps {
        let candidates = index.lookup(&dep.url);
        let repo_key = canonical(&dep.url).unwrap_or_else(|| dep.url.clone());
        let pick = picks.for_dep(dep, candidates);
        let checkout = match (pick.is_none(), chosen.get(&repo_key)) {
            (true, Some(c)) => Some(c.clone()),
            _ => match select(candidates, pick.as_deref()) {
                Selection::None => None,
                Selection::One(c) => Some(c.clone()),
                Selection::UnknownPick => {
                    let labels = labels(candidates);
                    problems.push(format!(
                        "{}: {} for {} (checkouts: {labels})",
                        errmsg::UNKNOWN_PICK,
                        pick.unwrap_or_default(),
                        dep.name
                    ));
                    continue;
                }
                Selection::Ambiguous(list) if interactive => Some(prompt_checkout(dep, &list)?),
                Selection::Ambiguous(list) => {
                    let labels: Vec<_> = list.iter().map(|c| c.label.as_str()).collect();
                    problems.push(format!(
                        "{}\n  {} ({}): {}",
                        errmsg::AMBIGUOUS_CHECKOUT,
                        dep.name,
                        dep.url,
                        labels.join(", ")
                    ));
                    continue;
                }
            },
        };
        let Some(checkout) = checkout else {
            outcomes.push((dep, Outcome::NoCheckout));
            continue;
        };
        chosen.entry(repo_key).or_insert_with(|| checkout.clone());
        outcomes.push((
            dep,
            match find_package(&checkout.path, &dep.name) {
                Some(path) => Outcome::Patched(
                    Patch {
                        url: dep.url.clone(),
                        name: dep.name.clone(),
                        path,
                    },
                    checkout.label.clone(),
                ),
                None => Outcome::NotInCheckout(checkout.label.clone()),
            },
        ));
    }
    if !problems.is_empty() {
        return Err(Fail(problems.join("\n")));
    }

    let mut patches = Vec::new();
    for (dep, outcome) in &outcomes {
        match outcome {
            Outcome::Patched(p, label) => {
                println!("patch  {} -> {label} ({})", dep.name, p.path.display());
                patches.push(p.clone());
            }
            Outcome::NoCheckout => {
                println!("keep   {} (no local checkout of {})", dep.name, dep.url)
            }
            Outcome::NotInCheckout(label) => println!("keep   {} (not found in {label})", dep.name),
        }
    }
    if patches.is_empty() {
        println!("nothing to patch");
        return Ok(());
    }
    let text = render(&patches);
    if args.dry_run {
        print!("\n{text}");
        return Ok(());
    }
    if !args.yes {
        if !interactive {
            print!("\n{text}");
            eprintln!(
                "not a terminal: nothing written; rerun with --yes to write {}",
                patch_file.display()
            );
            return Ok(());
        }
        let go = dialoguer::Confirm::new()
            .with_prompt(format!("Write {}?", patch_file.display()))
            .default(true)
            .interact()?;
        if !go {
            return Ok(());
        }
    }
    write(&root, &patch_file, &text, &patches)
}

fn labels(candidates: &[Checkout]) -> String {
    candidates
        .iter()
        .map(|c| c.label.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn prompt_checkout(dep: &GitDep, list: &[&Checkout]) -> Result<Checkout, Fail> {
    let items: Vec<String> = list
        .iter()
        .map(|c| format!("{}  ({})", c.label, c.path.display()))
        .collect();
    let i = dialoguer::Select::new()
        .with_prompt(format!(
            "Several checkouts of {} ({}); patch with",
            dep.name, dep.url
        ))
        .items(&items)
        .default(0)
        .interact()?;
    Ok(list[i].clone())
}

/// Write the patch file, the include and the gitignore entry, then confirm
/// cargo resolves every patched package from its checkout. On failure the
/// previous patch file is put back.
fn write(root: &Path, patch_file: &Path, text: &str, patches: &[Patch]) -> Result<(), Fail> {
    let previous = fs::read_to_string(patch_file).ok();
    fs::create_dir_all(patch_file.parent().unwrap_or(root))?;
    fs::write(patch_file, text)?;
    info!(message = logmsg::PATCH_WRITTEN, path = %patch_file.display());

    let restore = || -> Result<(), Fail> {
        match &previous {
            Some(old) => fs::write(patch_file, old)?,
            None => fs::remove_file(patch_file)?,
        }
        Ok(())
    };
    let verified = ensure_include_and_ignore(root).and_then(|()| verify(patches));
    if let Err(e) = verified {
        restore()?;
        return Err(e);
    }
    println!("wrote {}", patch_file.display());
    Ok(())
}

fn ensure_include_and_ignore(root: &Path) -> Result<(), Fail> {
    let config = root.join(".cargo/config.toml");
    if let Some(text) = cargo_config::ensure_include(fs::read_to_string(&config).ok().as_deref())? {
        fs::write(&config, text)?;
    }
    let ignore = root.join(".gitignore");
    if let Some(text) = gitignore::ensure_ignored(fs::read_to_string(&ignore).ok().as_deref()) {
        fs::write(&ignore, text)?;
    }
    Ok(())
}

fn verify(patches: &[Patch]) -> Result<(), Fail> {
    let meta = metadata()?;
    let unused: Vec<&str> = meta
        .stderr
        .lines()
        .filter(|l| l.contains(UNUSED_PATCH_WARNING))
        .collect();
    if !unused.is_empty() {
        return Err(Fail(format!(
            "{}:\n{}",
            errmsg::PATCH_NOT_USED,
            unused.join("\n")
        )));
    }
    let json: serde_json::Value = serde_json::from_str(&meta.json)?;
    let packages = json["packages"].as_array().cloned().unwrap_or_default();
    for p in patches {
        let resolved = packages.iter().any(|pkg| {
            pkg["name"] == p.name.as_str()
                && pkg["source"].is_null()
                && pkg["manifest_path"]
                    .as_str()
                    .and_then(|m| Path::new(m).parent())
                    .is_some_and(|dir| same_dir(dir, &p.path))
        });
        if !resolved {
            return Err(Fail(format!(
                "{}: {} at {}",
                errmsg::PATCH_NOT_USED,
                p.name,
                p.path.display()
            )));
        }
    }
    Ok(())
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}
