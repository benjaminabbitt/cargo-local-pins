//! The command line, shared by both programs: `cargo-local-pins` (run as
//! `cargo local-pins ...`, which passes `local-pins` first) and
//! `ctxloom-companion-local-pins` (the same commands, under the name a
//! companion host looks for).
//!
//! ```text
//! cargo local-pins [NAME]... [--search-path DIR]... [--pick [KEY=]LABEL]... [--yes] [--dry-run] [--reapply]
//! cargo local-pins repin [NAME]... [--search-path DIR]... [--pick [KEY=]LABEL]... [--stage] [--dry-run]
//! cargo local-pins scan [--search-path DIR]...
//! cargo local-pins clear [--yes]
//! cargo local-pins config add DEP --pick LABEL [--every-project]
//! cargo local-pins config show [NAME]... [--pick [KEY=]LABEL]...
//! cargo local-pins config search-path add DIR
//! cargo local-pins check
//! cargo local-pins hook pre-tool
//! cargo local-pins version
//! cargo local-pins loadout
//! ```
//!
//! Every command takes `--format text|json` (json when stdout is not a
//! terminal, as the family's envelope for answers and failures alike);
//! `loadout` speaks only yaml.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use clap::{Args, Parser, Subcommand};
use cli_support::{Failure, Said, Voice};
use companion::{Asked, Version};
use exit_code::Exit;
use presentation::{Catalog, Format, Render, Typed};
use serde::{Deserialize, Serialize, Serializer};
use tracing::info;

use crate::cargo_config::{self, PATCH_FILE};
use crate::config::Entry;
use crate::consumer::Consumer;
use crate::deps::{
    GitDep, Split, declared_git_deps, lock_new_splits, lock_specs, locked_git_deps,
    locked_git_versions,
};
use crate::error::{Error, Warning, io};
use crate::gitremote::{canonical, names_repo, repo_name};
use crate::guard::{self, Place};
use crate::locate::find_package;
use crate::render::{Patch, render as render_patch};
use crate::scan::{Checkout, Index, Search, Walked, branch_of};
use crate::select::{self, Selection, select};
use crate::{EN_US, LOADOUT, config, errmsg, gitignore, logmsg, repin};

const PROGRAM: &str = "local-pins";
const UNUSED_PATCH_WARNING: &str = "was not used in the crate graph";

/// Which program is running.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// `cargo-local-pins`, as cargo runs a subcommand.
    Cargo,
    /// `ctxloom-companion-local-pins`.
    Companion,
}

#[derive(Parser)]
#[command(name = "cargo", bin_name = "cargo")]
enum CargoLine {
    /// Patch pinned git dependencies with local checkouts
    #[command(name = PROGRAM, version)]
    LocalPins(Cli),
}

#[derive(Parser)]
#[command(name = "ctxloom-companion-local-pins", version)]
struct CompanionLine {
    #[command(flatten)]
    cli: Cli,
}

#[derive(Args)]
struct Cli {
    /// Output format: text, or json (the default when stdout is not a terminal)
    #[arg(long, global = true, value_name = "FORMAT")]
    format: Option<String>,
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
    /// Remove the generated patch file, restore Cargo.lock, and take back the
    /// include and the .gitignore line apply added
    Clear {
        /// Accepted as apply takes it; clear never asks
        #[arg(long, short)]
        yes: bool,
    },
    /// Move each pinned `rev` (every manifest, and Cargo.lock) to the HEAD of a local checkout
    Repin(RepinArgs),
    /// The home config: which dependencies are developed locally, and which checkout each gets here
    Config {
        #[command(subcommand)]
        cmd: ConfigCmd,
    },
    /// Refuse a staged or committed Cargo.lock that a patch rewrote (exit 48)
    Check,
    /// Run as a hook: `pre-tool` reads a PreToolUse payload on stdin and
    /// denies a `git commit` or `git push` that would take a patched lock
    Hook {
        #[command(subcommand)]
        event: HookEvent,
    },
    /// Print the name and version
    Version,
    /// Print what local-pins contributes to an agent session (yaml)
    Loadout,
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Declare a dependency as developed locally: write `dep = label` under this project's entry
    Add(ConfigAddArgs),
    /// Show, for this worktree, each dependency, the checkout chosen and the rule that chose it
    Show(ConfigShowArgs),
    /// The directories searched for checkouts
    SearchPath {
        #[command(subcommand)]
        cmd: SearchPathCmd,
    },
}

#[derive(Subcommand)]
enum SearchPathCmd {
    /// Add DIR to `search_paths`: with any set, only those are searched (no walk up)
    Add {
        #[arg(value_name = "DIR")]
        dir: String,
    },
}

#[derive(Args)]
struct ConfigAddArgs {
    /// A repository (its URL's last segment) or a crate
    #[arg(value_name = "DEP")]
    dep: String,
    /// The checkout label to use (any run of its path components)
    #[arg(long, value_name = "LABEL")]
    pick: String,
    /// Write under `"*"`, the entry every project shares, not this project's
    #[arg(long)]
    every_project: bool,
}

#[derive(Args)]
struct ConfigShowArgs {
    /// Show only these: a repository or a crate (default: this worktree's target set)
    #[arg(value_name = "NAME")]
    names: Vec<String>,
    #[command(flatten)]
    search: SearchArgs,
    /// Preview an explicit choice: LABEL, or REPO=LABEL / CRATE=LABEL (repeatable)
    #[arg(long, value_name = "[KEY=]LABEL")]
    pick: Vec<String>,
}

#[derive(Subcommand)]
enum HookEvent {
    /// Before a shell command: deny one that commits or pushes a patched lock
    PreTool,
}

#[derive(Args)]
struct SearchArgs {
    /// Directory to search for checkouts (repeatable; replaces the configured search path)
    #[arg(long = "search-path", value_name = "DIR")]
    search_paths: Vec<PathBuf>,
}

#[derive(Args)]
struct RepinArgs {
    /// Repin only these: a repository (its URL's last segment) or a crate (default: the target set)
    #[arg(value_name = "NAME")]
    names: Vec<String>,
    #[command(flatten)]
    search: SearchArgs,
    /// Choose among checkouts: LABEL, or REPO=LABEL / CRATE=LABEL (repeatable)
    #[arg(long, value_name = "[KEY=]LABEL")]
    pick: Vec<String>,
    /// `git add` exactly the files repin changed, and never prompt (the pre-commit form)
    #[arg(long)]
    stage: bool,
    /// Print what would change and change nothing
    #[arg(long)]
    dry_run: bool,
}

#[derive(Args)]
struct ApplyArgs {
    /// Patch only these: a repository (its URL's last segment) or a crate (default: the target set)
    #[arg(value_name = "NAME")]
    names: Vec<String>,
    #[command(flatten)]
    search: SearchArgs,
    /// Choose among checkouts: LABEL (any run of its path components, else any part of it), or REPO=LABEL / CRATE=LABEL (repeatable)
    #[arg(long, value_name = "[KEY=]LABEL")]
    pick: Vec<String>,
    /// Write without asking
    #[arg(long, short)]
    yes: bool,
    /// Print what would be written and write nothing
    #[arg(long)]
    dry_run: bool,
    /// The git-hook form: patch the target set (the config's dependencies for
    /// this project and those already patched), so a fresh worktree gets its
    /// pins; never prompt; write without asking; skip an ambiguous
    /// dependency; report a refusal, a skip or nothing-to-do as one line on
    /// stderr and exit 0
    #[arg(long)]
    reapply: bool,
}

impl From<Error> for Failure {
    fn from(e: Error) -> Failure {
        Failure::of(e)
    }
}

/// Run the program the way `mode` names, on the process's arguments.
pub fn main(mode: Mode) -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let mut args: Vec<String> = std::env::args().collect();
    let parsed = match mode {
        Mode::Cargo => {
            // `cargo local-pins ...` runs `cargo-local-pins local-pins ...`;
            // accept a direct `cargo-local-pins ...` too.
            if args.get(1).map(String::as_str) != Some(PROGRAM) {
                args.insert(1, PROGRAM.into());
            }
            CargoLine::try_parse_from(args).map(|CargoLine::LocalPins(cli)| cli)
        }
        Mode::Companion => CompanionLine::try_parse_from(args).map(|line| line.cli),
    };
    let cli = match parsed {
        Ok(cli) => cli,
        Err(e) => {
            let _ = e.print();
            return Exit::usage(e.use_stderr()).process(false);
        }
    };
    let stdout_is_terminal = io::stdout().is_terminal();
    let default_format = Format::choose(false, None, stdout_is_terminal);
    let catalog =
        Catalog::en_us(&[EN_US, companion::EN_US, cli_support::EN_US]).expect("the catalogs load");
    run(cli, default_format, &catalog)
}

/// Say a failure as the voice does (words on stderr, or the envelope's
/// `error` on stdout) and end with its exit.
fn fail(voice: &Voice, failure: Failure) -> ExitCode {
    let _ = voice.say(Said::Failure(&failure), &mut io::stderr());
    let _ = voice.close(&mut io::stdout());
    failure.exit.process(false)
}

fn run(cli: Cli, default_format: Format, catalog: &Catalog) -> ExitCode {
    let asked = match cli.format.as_deref().map(str::parse::<Asked>) {
        None => None,
        Some(Ok(asked)) => Some(asked),
        Some(Err(unknown)) => {
            return fail(
                &Voice::new(PROGRAM, default_format, catalog),
                refused(unknown),
            );
        }
    };
    let format = match asked {
        Some(Asked::Format(f)) => f,
        _ => default_format,
    };
    let voice = Voice::new(PROGRAM, format, catalog);
    match dispatch(cli, asked, &voice) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => fail(&voice, failure),
    }
}

fn dispatch(cli: Cli, asked: Option<Asked>, voice: &Voice) -> Result<(), Failure> {
    match cli.command {
        Some(Cmd::Loadout) => {
            companion::loadout(asked, LOADOUT, &mut io::stdout()).map_err(Failure::of)
        }
        // Every other command speaks text or json; yaml is refused.
        _ if asked == Some(Asked::Yaml) => Err(refused(presentation::UnknownFormat {
            value: "yaml".into(),
        })),
        Some(Cmd::Version) => emit(
            voice,
            &VersionView(Version {
                name: PROGRAM,
                version: env!("CARGO_PKG_VERSION"),
                lock_protocol: 0,
            }),
        ),
        Some(Cmd::Scan { search }) => run_scan(&search, voice),
        Some(Cmd::Clear { yes: _ }) => run_clear(voice),
        Some(Cmd::Repin(args)) => run_repin(&args, voice),
        Some(Cmd::Config { cmd }) => run_config(&cmd, voice),
        Some(Cmd::Check) => run_check(voice),
        Some(Cmd::Hook {
            event: HookEvent::PreTool,
        }) => {
            run_pre_tool();
            Ok(())
        }
        None => run_apply(&cli.apply, voice),
    }
}

// ---- check and the hook ------------------------------------------------------

#[derive(Serialize)]
struct CheckReport {
    ok: bool,
    checked: [&'static str; 2],
}

impl View for CheckReport {
    const TYPE: &'static str = "local-pins.cli.v1.Check";
}

impl Render for CheckReport {
    fn json(&self) -> impl Serialize + '_ {
        self
    }

    fn text(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(out, "ok: no staged or committed Cargo.lock is patched")
    }
}

fn run_check(voice: &Voice) -> Result<(), Failure> {
    let here = std::env::current_dir().map_err(|e| io("reading the current directory", e))?;
    guard::check(&here, &[Place::Staged, Place::Head])?;
    emit(
        voice,
        &CheckReport {
            ok: true,
            checked: ["staged", "HEAD"],
        },
    )
}

/// The pre-tool hook: a denial on stdout, or nothing. It never fails.
fn run_pre_tool() {
    let mut payload = String::new();
    if io::Read::read_to_string(&mut io::stdin(), &mut payload).is_err() {
        return;
    }
    let Ok(catalog) = Catalog::en_us(&[EN_US]) else {
        return;
    };
    if let Some(reason) = guard::pre_tool(&payload, |e| catalog.message(e)) {
        println!("{}", guard::deny(&reason));
    }
}

/// A usage error: refused.
fn refused(cause: impl coded_diagnostic::Diagnostic + 'static) -> Failure {
    Failure::new(cause, Exit::REFUSED)
}

/// A [`Render`]ed answer that names its schema: the envelope's `type`.
trait View: Render {
    /// The value's schema name, versioned (`local-pins.cli.v1.Scan`).
    const TYPE: &'static str;
}

/// A view's JSON as the envelope's value.
struct Doc<'a, V>(&'a V);

impl<V: View> Typed for Doc<'_, V> {
    const TYPE: &'static str = V::TYPE;
}

impl<V: View> Serialize for Doc<'_, V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.json().serialize(serializer)
    }
}

/// Say a command's answer: the words under text, the envelope under json.
fn emit<V: View>(voice: &Voice, view: &V) -> Result<(), Failure> {
    voice
        .answer(&mut io::stdout(), &Doc(view), |out| view.text(out))
        .map_err(|e| Failure::of(io("writing the answer", e)))
}

/// `version`'s answer: companion's, named.
struct VersionView<'a>(Version<'a>);

impl Render for VersionView<'_> {
    fn json(&self) -> impl Serialize + '_ {
        &self.0
    }

    fn text(&self, out: &mut dyn Write) -> io::Result<()> {
        self.0.text(out)
    }
}

impl View for VersionView<'_> {
    const TYPE: &'static str = "local-pins.cli.v1.Version";
}

// ---- cargo -----------------------------------------------------------------

fn cargo() -> Command {
    crate::git::unlocate(Command::new(
        std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()),
    ))
}

/// The workspace root: where `.cargo/` and `.gitignore` go.
fn workspace_root() -> Result<PathBuf, Error> {
    let out = cargo()
        .args(["locate-project", "--workspace", "--message-format", "plain"])
        .output()
        .map_err(|e| io("running cargo", e))?;
    if !out.status.success() {
        return Err(Error::NotACargoProject {
            detail: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        });
    }
    let manifest = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    Ok(manifest.parent().unwrap_or(Path::new(".")).to_path_buf())
}

struct Metadata {
    json: String,
    stderr: String,
}

fn metadata(extra: &[&str]) -> Result<Metadata, Error> {
    let out = cargo()
        .args(["metadata", "--format-version", "1"])
        .args(extra)
        .output()
        .map_err(|e| io("running cargo", e))?;
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() {
        return Err(Error::CargoMetadataFailed {
            detail: stderr.trim().to_string(),
        });
    }
    Ok(Metadata {
        json: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr,
    })
}

/// Every git package of the project, read without resolving its graph (so
/// a crate only a local checkout has is no obstacle): what the manifests
/// declare, what the lock holds, and what the patch file already patches
/// (a patched package's lock entry has no git source).
fn project_git_deps(root: &Path, patch_file: &Path) -> Result<Vec<GitDep>, Error> {
    let bad = |e: crate::deps::DepsError| Error::BadMetadata {
        detail: e.to_string(),
    };
    let mut deps: BTreeSet<GitDep> = declared_git_deps(&metadata(&["--no-deps"])?.json)
        .map_err(bad)?
        .into_iter()
        .collect();
    if let Ok(lock) = fs::read_to_string(root.join("Cargo.lock")) {
        deps.extend(locked_git_deps(&lock).map_err(bad)?);
    }
    if let Ok(text) = fs::read_to_string(patch_file) {
        deps.extend(patched(&text));
    }
    Ok(deps.into_iter().collect())
}

/// The packages a patch file patches.
fn patched(text: &str) -> Vec<GitDep> {
    let Ok(doc) = text.parse::<toml_edit::DocumentMut>() else {
        return Vec::new();
    };
    let Some(sources) = doc.get("patch").and_then(|p| p.as_table_like()) else {
        return Vec::new();
    };
    sources
        .iter()
        .filter_map(|(url, entries)| Some((url, entries.as_table_like()?)))
        .flat_map(|(url, entries)| {
            entries.iter().map(move |(name, _)| GitDep {
                name: name.to_string(),
                url: url.to_string(),
            })
        })
        .collect()
}

// ---- search path -----------------------------------------------------------

/// Where the home config is, and what it says (the defaults when there is
/// no file).
pub(crate) fn home_config() -> Result<(PathBuf, config::HomeConfig), Error> {
    let home = config::real_home();
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let path = config::config_path(&home, xdg.as_deref());
    let fs = host_fs()?;
    let loaded = config::load(&fs, &path).map_err(bad_config)?;
    Ok((path, loaded.map(|o| o.object).unwrap_or_default()))
}

fn bad_config(e: config::ConfigError) -> Error {
    Error::BadConfig {
        detail: e.to_string(),
    }
}

/// The real filesystem, through the family's seam.
fn host_fs() -> Result<file_system::Os, Error> {
    let cwd = std::env::current_dir().map_err(|e| io("reading the current directory", e))?;
    file_system::Os::new(os::host(), &cwd).map_err(|e| io("opening the filesystem", e))
}

/// How checkouts are looked for from `start`: `--search-path`, else the
/// config's `search_paths`, else a walk up from `start` to the user's home.
fn search_plan(args: &SearchArgs, start: &Path) -> Result<Search, Error> {
    let home = config::real_home();
    let explicit = if args.search_paths.is_empty() {
        home_config()?.1.search_paths(&home)
    } else {
        Some(args.search_paths.clone())
    };
    Ok(Search::plan(explicit, start, &home))
}

/// Where a search starts: the project's workspace root when there is one,
/// else the working directory.
fn search_start() -> Result<PathBuf, Error> {
    match workspace_root() {
        Ok(root) => Ok(root),
        Err(_) => std::env::current_dir().map_err(|e| io("reading the current directory", e)),
    }
}

// ---- scan ------------------------------------------------------------------

#[derive(Serialize)]
struct ScanRow {
    label: String,
    path: String,
    remotes: Vec<String>,
}

struct ScanReport(Vec<ScanRow>);

impl View for ScanReport {
    const TYPE: &'static str = "local-pins.cli.v1.Scan";
}

impl Render for ScanReport {
    fn json(&self) -> impl Serialize + '_ {
        &self.0
    }

    /// One `label<TAB>path<TAB>remote` line per remote.
    fn text(&self, out: &mut dyn Write) -> io::Result<()> {
        for row in &self.0 {
            for remote in &row.remotes {
                writeln!(out, "{}\t{}\t{remote}", row.label, row.path)?;
            }
        }
        Ok(())
    }
}

fn run_scan(search: &SearchArgs, voice: &Voice) -> Result<(), Failure> {
    let rows = search_plan(search, &search_start()?)?
        .scan()
        .into_iter()
        .map(|c| ScanRow {
            label: c.label,
            path: c.path.display().to_string(),
            remotes: c.remotes,
        })
        .collect();
    emit(voice, &ScanReport(rows))
}

// ---- config ----------------------------------------------------------------

fn run_config(cmd: &ConfigCmd, voice: &Voice) -> Result<(), Failure> {
    match cmd {
        ConfigCmd::Add(args) => run_config_add(args, voice),
        ConfigCmd::Show(args) => run_config_show(args, voice),
        ConfigCmd::SearchPath {
            cmd: SearchPathCmd::Add { dir },
        } => run_search_path_add(dir, voice),
    }
}

#[derive(Serialize)]
struct ConfigWritten {
    file: String,
    /// What was written: `[local.<key>] dep = label`, or `search_paths`.
    key: Option<String>,
    dep: Option<String>,
    label: String,
}

impl View for ConfigWritten {
    const TYPE: &'static str = "local-pins.cli.v1.ConfigWritten";
}

impl Render for ConfigWritten {
    fn json(&self) -> impl Serialize + '_ {
        self
    }

    fn text(&self, out: &mut dyn Write) -> io::Result<()> {
        match (&self.key, &self.dep) {
            (Some(key), Some(dep)) => writeln!(
                out,
                "added {dep} = \"{}\" under [local.\"{key}\"] in {}",
                self.label, self.file
            ),
            _ => writeln!(out, "added {} to search_paths in {}", self.label, self.file),
        }
    }
}

fn run_config_add(args: &ConfigAddArgs, voice: &Voice) -> Result<(), Failure> {
    let (file, _) = home_config()?;
    let key = if args.every_project {
        config::EVERY_PROJECT.to_string()
    } else {
        Consumer::read(&workspace_root()?)?.own_key()?.to_string()
    };
    config::add(&host_fs()?, &file, &key, &args.dep, &args.pick).map_err(bad_config)?;
    emit(
        voice,
        &ConfigWritten {
            file: file.display().to_string(),
            key: Some(key),
            dep: Some(args.dep.clone()),
            label: args.pick.clone(),
        },
    )
}

fn run_search_path_add(dir: &str, voice: &Voice) -> Result<(), Failure> {
    let (file, _) = home_config()?;
    // The config resolves a relative path against the home, so a relative
    // one given here is written as the absolute path it names from here.
    let stored = if dir.starts_with('~') || Path::new(dir).is_absolute() {
        dir.to_string()
    } else {
        std::env::current_dir()
            .map_err(|e| io("reading the current directory", e))?
            .join(dir)
            .display()
            .to_string()
    };
    config::add_search_path(&host_fs()?, &file, &stored).map_err(bad_config)?;
    emit(
        voice,
        &ConfigWritten {
            file: file.display().to_string(),
            key: None,
            dep: None,
            label: stored,
        },
    )
}

#[derive(Serialize)]
struct ShownConsumer {
    root: String,
    /// The canonical remote keys, the first being what `config add` writes.
    remotes: Vec<String>,
    /// The first of them, or null.
    remote: Option<String>,
    /// The `[local]` key the config has an entry for, or null.
    project_key: Option<String>,
    /// The checked-out branch, or null when HEAD is detached.
    branch: Option<String>,
}

#[derive(Serialize)]
struct ShownSearch {
    /// `explicit` (roots set in the config or by `--search-path`: searched
    /// exactly) or `walk-up` (none set: from `from` up to `to`, the home).
    mode: &'static str,
    roots: Vec<String>,
    from: Option<String>,
    to: Option<String>,
    /// A walk up: the highest directory scanned (it stops as soon as every
    /// target dependency has a candidate), or null.
    reached: Option<String>,
    /// A walk up: it went all the way to `to`.
    complete: Option<bool>,
    /// A walk up: what stopping early costs.
    note: Option<&'static str>,
}

#[derive(Serialize)]
struct ShownCheckout {
    label: String,
    path: String,
}

#[derive(Serialize)]
struct ShownDependency {
    name: String,
    url: String,
    crates: Vec<String>,
    /// The rule that chose the checkout (`pick`, `patch`, `branch`,
    /// `config-project`, `config-every-project`, `primary`, `only-checkout`), or
    /// `ambiguous` or `no-checkout` when none did.
    rule: String,
    checkout: Option<ShownCheckout>,
    /// The labels of every checkout of it found.
    candidates: Vec<String>,
    config_label: Option<String>,
    /// `project` or `every-project`: the config entry the label is from.
    config_entry: Option<Entry>,
}

#[derive(Serialize)]
struct ShowReport {
    consumer: ShownConsumer,
    config: String,
    search: ShownSearch,
    dependencies: Vec<ShownDependency>,
}

impl View for ShowReport {
    const TYPE: &'static str = "local-pins.cli.v1.ConfigShow";
}

impl Render for ShowReport {
    fn json(&self) -> impl Serialize + '_ {
        self
    }

    fn text(&self, out: &mut dyn Write) -> io::Result<()> {
        let c = &self.consumer;
        writeln!(
            out,
            "project  {}  branch {}",
            c.remote.as_deref().unwrap_or("(no remote)"),
            c.branch.as_deref().unwrap_or("(detached)")
        )?;
        writeln!(out, "config   {}", self.config)?;
        match (self.search.mode, &self.search.from, &self.search.to) {
            ("walk-up", Some(from), Some(to)) => {
                writeln!(out, "search   walk up from {from} to {to}")?;
                if let Some(reached) = &self.search.reached {
                    writeln!(out, "         reached {reached}")?;
                }
                if let Some(note) = self.search.note {
                    writeln!(out, "         {note}")?;
                }
            }
            _ => writeln!(out, "search   {}", self.search.roots.join(", "))?,
        }
        for d in &self.dependencies {
            match &d.checkout {
                Some(co) => write!(
                    out,
                    "{}  ->  {} ({})  [{}]",
                    d.name, co.label, co.path, d.rule
                )?,
                None if d.rule == "ambiguous" => write!(
                    out,
                    "{}  ->  several: {}  [ambiguous]",
                    d.name,
                    d.candidates.join(", ")
                )?,
                None => write!(
                    out,
                    "{}  ->  no local checkout of {}  [{}]",
                    d.name, d.url, d.rule
                )?,
            }
            if let (Some(label), Some(entry)) = (&d.config_label, d.config_entry) {
                let from = match entry {
                    Entry::Project => "this project",
                    Entry::EveryProject => "every project",
                };
                write!(out, "  config: {label} ({from})")?;
            }
            writeln!(out)?;
        }
        if self.dependencies.is_empty() {
            writeln!(out, "{}", errmsg::NOTHING_TO_DO)?;
        }
        Ok(())
    }
}

fn run_config_show(args: &ConfigShowArgs, voice: &Voice) -> Result<(), Failure> {
    let root = workspace_root()?;
    let patch_file = root.join(".cargo").join(PATCH_FILE);
    let deps = project_git_deps(&root, &patch_file)?;
    let consumer = Consumer::read(&root)?;
    let patch_text = fs::read_to_string(&patch_file).unwrap_or_default();
    let applied = applied_paths(&patch_text);
    let in_patch = patched(&patch_text);
    let Resolved {
        index,
        search,
        reached,
        complete,
        choices,
        ..
    } = resolve(
        &deps,
        &Request {
            names: &args.names,
            search: &args.search,
            pick: &args.pick,
            applied: &applied,
            prompt: false,
            crates_pick_repos: false,
            consumer: &consumer,
            patched: &in_patch,
            everything_unconfigured: false,
        },
    )?;
    let mut dependencies: Vec<ShownDependency> = choices
        .iter()
        .map(|(repo, choice)| {
            let label = label_for(repo, &consumer.labels);
            let (rule, checkout) = match choice {
                Choice::Chosen(c, rule) => (
                    serde_json::to_value(rule)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_default(),
                    Some(ShownCheckout {
                        label: c.label.clone(),
                        path: c.path.display().to_string(),
                    }),
                ),
                Choice::Ambiguous(_) => ("ambiguous".to_string(), None),
                Choice::NoCheckout => ("no-checkout".to_string(), None),
            };
            ShownDependency {
                name: repo_name(&repo.url).unwrap_or_else(|| repo.url.clone()),
                url: repo.url.clone(),
                crates: repo.deps.iter().map(|d| d.name.clone()).collect(),
                rule,
                checkout,
                candidates: index
                    .lookup(&repo.url)
                    .iter()
                    .map(|c| c.label.clone())
                    .collect(),
                config_label: label.map(|l| l.label.clone()),
                config_entry: label.map(|l| l.from),
            }
        })
        .collect();
    dependencies.sort_by(|a, b| a.name.cmp(&b.name));
    let shown_search = match &search {
        Search::Explicit(roots) => ShownSearch {
            mode: "explicit",
            roots: roots.iter().map(|r| r.display().to_string()).collect(),
            from: None,
            to: None,
            reached: None,
            complete: None,
            note: None,
        },
        Search::WalkUp { from, to } => ShownSearch {
            mode: "walk-up",
            roots: Vec::new(),
            from: Some(from.display().to_string()),
            to: Some(to.display().to_string()),
            reached: reached.as_ref().map(|r| r.display().to_string()),
            complete: Some(complete),
            note: Some(errmsg::WALK_UP_TRADE_OFF),
        },
    };
    emit(
        voice,
        &ShowReport {
            consumer: ShownConsumer {
                root: root.display().to_string(),
                remote: consumer.remote_keys.first().cloned(),
                remotes: consumer.remote_keys.clone(),
                project_key: consumer.project_key.clone(),
                branch: consumer.branch.clone(),
            },
            config: consumer.config_path.display().to_string(),
            search: shown_search,
            dependencies,
        },
    )
}

// ---- clear -----------------------------------------------------------------

#[derive(Serialize)]
struct ClearReport {
    /// The patch file removed, or null when there was none.
    removed: Option<String>,
    patch_file: String,
    /// The Cargo.lock put back as it was before the first patch, or null.
    restored_lock: Option<String>,
    /// The config files whose edits by apply were taken back: the include
    /// in `.cargo/config.toml`, the `.gitignore` entry.
    config_reverted: Vec<&'static str>,
}

impl View for ClearReport {
    const TYPE: &'static str = "local-pins.cli.v1.Clear";
}

impl Render for ClearReport {
    fn json(&self) -> impl Serialize + '_ {
        self
    }

    fn text(&self, out: &mut dyn Write) -> io::Result<()> {
        match &self.removed {
            Some(path) => writeln!(out, "removed {path}")?,
            None => writeln!(out, "no patch file at {}", self.patch_file)?,
        }
        if let Some(lock) = &self.restored_lock {
            writeln!(out, "restored {lock} as it was before patching")?;
        }
        for name in &self.config_reverted {
            writeln!(out, "reverted {name} (took back what apply added)")?;
        }
        Ok(())
    }
}

fn run_clear(voice: &Voice) -> Result<(), Failure> {
    let root = workspace_root()?;
    let patch_file = root.join(".cargo").join(PATCH_FILE);
    let removed = if patch_file.exists() {
        fs::remove_file(&patch_file).map_err(|e| io("removing the patch file", e))?;
        Some(patch_file.display().to_string())
    } else {
        None
    };
    let lock = root.join("Cargo.lock");
    let restored_lock = match saved_lock_path(&root) {
        Some(saved) if saved.exists() => {
            fs::copy(&saved, &lock).map_err(|e| io("restoring Cargo.lock", e))?;
            fs::remove_file(&saved).map_err(|e| io("removing the saved Cargo.lock", e))?;
            Some(lock.display().to_string())
        }
        _ => None,
    };
    let config_reverted = revert_config_edits(&root)?;
    emit(
        voice,
        &ClearReport {
            removed,
            patch_file: patch_file.display().to_string(),
            restored_lock,
            config_reverted,
        },
    )
}

/// What apply did to the config files, kept for `clear` beside the saved
/// lock: per file, its text before apply's last edit (none: apply created
/// it) and the text apply left.
#[derive(Serialize, Deserialize, Default)]
struct ConfigEdits {
    files: BTreeMap<String, EditedFile>,
}

#[derive(Serialize, Deserialize)]
struct EditedFile {
    before: Option<String>,
    after: String,
}

fn config_edits_path(root: &Path) -> Option<PathBuf> {
    state_dir(root).map(|dir| dir.join("config-edits.json"))
}

fn read_config_edits(root: &Path) -> ConfigEdits {
    config_edits_path(root)
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Record that apply changed `name` from `before` to `after`, keeping the
/// record of the other file. Nothing is kept outside a git checkout.
fn record_config_edits(
    root: &Path,
    edits: Vec<(&'static str, Option<String>, String)>,
) -> Result<(), Error> {
    let Some(path) = config_edits_path(root) else {
        return Ok(());
    };
    let mut record = read_config_edits(root);
    for (name, before, after) in edits {
        record
            .files
            .insert(name.to_string(), EditedFile { before, after });
    }
    let text = serde_json::to_string_pretty(&record).expect("the record serializes");
    fs::create_dir_all(path.parent().unwrap_or(root))
        .map_err(|e| io("recording the config edits", e))?;
    fs::write(&path, text).map_err(|e| io("recording the config edits", e))
}

/// Take back what apply added to the config files, and nothing else: a file
/// apply left untouched since is put back as it was; one edited since loses
/// only apply's include or `.gitignore` line; one apply created is removed
/// once nothing else is in it. `.cargo/`, left empty, goes too. Returns the
/// files changed.
fn revert_config_edits(root: &Path) -> Result<Vec<&'static str>, Error> {
    let record = read_config_edits(root);
    let mut reverted = Vec::new();
    for name in [CARGO_CONFIG, GITIGNORE] {
        let Some(edit) = record.files.get(name) else {
            continue;
        };
        let path = root.join(name);
        let Ok(current) = fs::read_to_string(&path) else {
            continue;
        };
        let target = if current == edit.after {
            edit.before.clone()
        } else {
            let without = match name {
                CARGO_CONFIG => cargo_config::remove_include(&current).ok().flatten(),
                _ => gitignore::remove_ignored(&current),
            };
            match without {
                None => continue,
                Some(text) if edit.before.is_none() && text.trim().is_empty() => None,
                Some(text) => Some(text),
            }
        };
        match target {
            Some(text) => fs::write(&path, text),
            None => fs::remove_file(&path),
        }
        .map_err(|e| io(&format!("reverting {name}"), e))?;
        reverted.push(name);
    }
    if let Some(path) = config_edits_path(root)
        && path.exists()
    {
        fs::remove_file(&path).map_err(|e| io("removing the config edits record", e))?;
    }
    let dot_cargo = root.join(".cargo");
    if fs::read_dir(&dot_cargo).is_ok_and(|mut d| d.next().is_none()) {
        fs::remove_dir(&dot_cargo).map_err(|e| io("removing the empty .cargo", e))?;
    }
    Ok(reverted)
}

/// Where the workspace's Cargo.lock from before its first patch is kept:
/// inside the checkout's git directory (never committed, per worktree, and
/// not cleaned by `cargo clean`), under the workspace's path in the
/// checkout. None outside a git checkout.
fn saved_lock_path(root: &Path) -> Option<PathBuf> {
    state_dir(root).map(|dir| dir.join("Cargo.lock"))
}

/// Where local-pins keeps a workspace's state between commands: inside the
/// checkout's git directory, under the workspace's path in the checkout.
fn state_dir(root: &Path) -> Option<PathBuf> {
    let git = |args: &[&str]| {
        let out = crate::git::git(root).args(args).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let git_dir = git(&["rev-parse", "--absolute-git-dir"])?;
    let prefix = git(&["rev-parse", "--show-prefix"])?;
    Some(PathBuf::from(git_dir).join("local-pins").join(prefix))
}

// ---- repin -------------------------------------------------------------------

#[derive(Serialize)]
struct RepinRow {
    file: String,
    package: String,
    old: String,
    new: String,
}

#[derive(Serialize)]
struct RepinReport {
    dry_run: bool,
    repinned: Vec<RepinRow>,
    /// Packages left alone: no local checkout of their repository.
    kept: Vec<KeptRow>,
    /// The lock rewritten, or null.
    lock: Option<String>,
    /// The files `git add`ed (`--stage`).
    staged: Vec<String>,
}

impl View for RepinReport {
    const TYPE: &'static str = "local-pins.cli.v1.Repin";
}

impl Render for RepinReport {
    fn json(&self) -> impl Serialize + '_ {
        self
    }

    fn text(&self, out: &mut dyn Write) -> io::Result<()> {
        let verb = if self.dry_run {
            "would repin"
        } else {
            "repinned"
        };
        for r in &self.repinned {
            writeln!(
                out,
                "{verb} {}: {} {} -> {}",
                r.file,
                r.package,
                &r.old[..r.old.len().min(8)],
                &r.new[..r.new.len().min(8)]
            )?;
        }
        for k in &self.kept {
            writeln!(out, "keep   {} (no local checkout of {})", k.name, k.url)?;
        }
        if let Some(lock) = &self.lock {
            writeln!(out, "{verb} {lock}")?;
        }
        for file in &self.staged {
            writeln!(out, "staged {file}")?;
        }
        if self.repinned.is_empty() {
            writeln!(out, "repin: up to date")?;
        }
        Ok(())
    }
}

/// The directories a patch file's entries point at.
fn applied_paths(patch_text: &str) -> Vec<PathBuf> {
    let Ok(doc) = patch_text.parse::<toml_edit::DocumentMut>() else {
        return Vec::new();
    };
    let Some(sources) = doc.get("patch").and_then(|p| p.as_table_like()) else {
        return Vec::new();
    };
    sources
        .iter()
        .filter_map(|(_, entries)| entries.as_table_like())
        .flat_map(|entries| entries.iter())
        .filter_map(|(_, entry)| entry.get("path")?.as_str().map(PathBuf::from))
        .collect()
}

/// The manifests of the workspace: every member's, and the root's.
fn workspace_manifests(no_deps_json: &str) -> Result<Vec<PathBuf>, Error> {
    let bad = |detail: &str| Error::BadMetadata {
        detail: detail.to_string(),
    };
    let meta: serde_json::Value =
        serde_json::from_str(no_deps_json).map_err(|e| bad(&e.to_string()))?;
    let mut found: BTreeSet<PathBuf> = meta["packages"]
        .as_array()
        .ok_or_else(|| bad("no packages array"))?
        .iter()
        .filter_map(|p| p["manifest_path"].as_str().map(PathBuf::from))
        .collect();
    if let Some(root) = meta["workspace_root"].as_str() {
        let manifest = Path::new(root).join("Cargo.toml");
        if manifest.is_file() {
            found.insert(manifest);
        }
    }
    Ok(found.into_iter().collect())
}

fn run_repin(args: &RepinArgs, voice: &Voice) -> Result<(), Failure> {
    let root = workspace_root()?;
    let patch_file = root.join(".cargo").join(PATCH_FILE);
    let meta = metadata(&["--no-deps"])?;
    let deps = declared_git_deps(&meta.json).map_err(|e| Error::BadMetadata {
        detail: e.to_string(),
    })?;
    let manifests = workspace_manifests(&meta.json)?;
    let mut report = RepinReport {
        dry_run: args.dry_run,
        repinned: Vec::new(),
        kept: Vec::new(),
        lock: None,
        staged: Vec::new(),
    };
    let consumer = Consumer::read(&root)?;
    let patch_text = fs::read_to_string(&patch_file).unwrap_or_default();
    let applied = applied_paths(&patch_text);
    let in_patch = patched(&patch_text);
    let Resolved {
        picks,
        mut choices,
        idle,
        ..
    } = resolve(
        &deps,
        &Request {
            names: &args.names,
            search: &args.search,
            pick: &args.pick,
            applied: &applied,
            prompt: !args.stage && io::stdin().is_terminal(),
            crates_pick_repos: true,
            consumer: &consumer,
            patched: &in_patch,
            everything_unconfigured: false,
        },
    )?;
    if idle {
        eprintln!("local-pins: {}", errmsg::REPIN_NO_TARGET);
        return emit(voice, &report);
    }
    if args.stage {
        for line in skip_ambiguous(&mut choices, &picks) {
            eprintln!("{line}");
        }
    }
    let ambiguous = ambiguous_lines(&choices, &picks);
    if !ambiguous.is_empty() {
        return Err(Error::AmbiguousCheckout { choices: ambiguous }.into());
    }

    // What each repository's chosen checkout is; refuse before any write.
    let mut warnings: Vec<Warning> = Vec::new();
    let mut heads: BTreeMap<String, String> = BTreeMap::new();
    let mut checkouts: BTreeMap<String, (String, PathBuf)> = BTreeMap::new();
    let mut local: Vec<(String, PathBuf)> = Vec::new();
    for (repo, choice) in &choices {
        let Choice::Chosen(checkout, _) = choice else {
            for dep in &repo.deps {
                report.kept.push(kept(dep, "no-checkout", None));
            }
            continue;
        };
        let name = repo_name(&repo.url).unwrap_or_else(|| repo.url.clone());
        let at = checkout.path.display().to_string();
        let seen = repin::inspect(&checkout.path, &repo.url);
        if let Some(problem) = seen.problems.first() {
            return Err(match problem {
                repin::Problem::Dirty => Error::DirtyCheckout {
                    repo: name,
                    path: at,
                },
                repin::Problem::Detached => Error::DetachedCheckout {
                    repo: name,
                    path: at,
                },
                repin::Problem::Diverged { upstream, tip } => Error::DivergedCheckout {
                    repo: name,
                    path: at,
                    upstream: upstream.clone(),
                    tip: tip.clone(),
                },
            }
            .into());
        }
        let detail = match &seen.pushed {
            repin::Pushed::Yes => None,
            repin::Pushed::No { upstream, ahead } => {
                Some(format!("{ahead} commit(s) ahead of {upstream}"))
            }
            repin::Pushed::Unknown => Some("no remote branch of it is known here".to_string()),
        };
        if let Some(detail) = detail {
            let warning = Warning::UnpushedHead {
                repo: name.clone(),
                rev: seen.head.clone(),
                detail,
            };
            warnings.push(warning);
        }
        let key = canonical(&repo.url).unwrap_or_else(|| repo.url.clone());
        checkouts.insert(key.clone(), (name, checkout.path.clone()));
        heads.insert(key, seen.head);
        local.push((repo.url.clone(), checkout.path.clone()));
    }
    for warning in &warnings {
        let _ = voice.say(Said::Notice(warning), &mut io::stderr());
    }

    // The new text of every manifest that pins one of them.
    let mut edits: Vec<(PathBuf, Vec<u8>, String)> = Vec::new();
    let behind: RefCell<Vec<Error>> = RefCell::new(Vec::new());
    let mut packages: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for manifest in &manifests {
        let old = fs::read_to_string(manifest).map_err(|e| io("reading a manifest", e))?;
        let (new, changes) = repin::rewrite_revs(&old, |url, pin| {
            let key = canonical(url)?;
            let head = heads.get(&key)?;
            let (repo, path) = checkouts.get(&key)?;
            if repin::is_behind(path, head, pin) {
                let refusal = Error::RepinBehindPin {
                    repo: repo.clone(),
                    pin: pin.to_string(),
                    head: head.clone(),
                    path: path.display().to_string(),
                };
                if !behind.borrow().contains(&refusal) {
                    behind.borrow_mut().push(refusal);
                }
                return None;
            }
            Some(head.clone())
        })
        .map_err(|e| Error::BadCargoConfig {
            detail: format!("{}: {e}", manifest.display()),
        })?;
        for c in changes {
            packages
                .entry(c.package.clone())
                .or_default()
                .insert(c.old.clone());
            report.repinned.push(RepinRow {
                file: relative(&root, manifest),
                package: c.package,
                old: c.old,
                new: c.new,
            });
        }
        if new != old {
            edits.push((manifest.clone(), old.into_bytes(), new));
        }
    }
    let mut behind = behind.into_inner();
    if !behind.is_empty() {
        if !args.stage {
            return Err(behind.swap_remove(0).into());
        }
        // The hook form: the commit goes on with the pins it has.
        for refusal in &behind {
            let _ = voice.say(Said::Notice(refusal), &mut io::stderr());
        }
    }
    if args.dry_run {
        return emit(voice, &report);
    }
    if edits.is_empty() {
        // The working lock is patched while a patch is applied, and a commit
        // that takes it (`git commit -a`) would commit the checkouts' paths.
        // So the index gets the unpatched lock even when no pin moves; the
        // working lock stays patched, for building.
        if args.stage && patch_file.exists() {
            report.staged = stage_unpatched_lock(&root, &patch_file, &local)?;
        }
        return emit(voice, &report);
    }
    let lock = match update_pins(&root, &patch_file, &edits, &packages, &heads, &local)? {
        Pinned::Moved(lock) => lock,
        Pinned::WouldSplit(splits) => {
            let refusal = Error::RepinWouldSplit {
                splits: describe_splits(&splits),
            };
            if !args.stage {
                return Err(refusal.into());
            }
            // The hook form: the commit goes on with the old, coherent pins.
            let _ = voice.say(Said::Notice(&refusal), &mut io::stderr());
            report.repinned.clear();
            if patch_file.exists() {
                report.staged = stage_unpatched_lock(&root, &patch_file, &local)?;
            }
            return emit(voice, &report);
        }
    };
    report.lock = lock.as_ref().map(|_| "Cargo.lock".to_string());
    if args.stage {
        let mut files: Vec<String> = edits.iter().map(|(p, _, _)| relative(&root, p)).collect();
        if report.lock.is_some() && git_tracks(&root, "Cargo.lock") {
            files.push("Cargo.lock".to_string());
        }
        git_add(&root, &files)?;
        report.staged = files;
        // The hook form: a commit must not move a pin unnoticed. Stderr, so
        // it is seen whatever the format (a hook's stdout is no terminal).
        for line in moved_pin_lines(&report.repinned) {
            eprintln!("{line}");
        }
    }
    emit(voice, &report)
}

/// One line per pin moved, a pin repinned in several manifests once.
fn moved_pin_lines(rows: &[RepinRow]) -> Vec<String> {
    let short = |rev: &str| rev[..rev.len().min(8)].to_string();
    let moved: BTreeSet<(&str, &str, &str)> = rows
        .iter()
        .map(|r| (r.package.as_str(), r.old.as_str(), r.new.as_str()))
        .collect();
    moved
        .into_iter()
        .map(|(package, old, new)| {
            format!(
                "local-pins: {} {package} {} -> {}",
                errmsg::REPINNED,
                short(old),
                short(new)
            )
        })
        .collect()
}

/// What a split reads as in the refusal: the repository, its revs, and who
/// pins the other one.
fn describe_splits(splits: &[Split]) -> String {
    splits
        .iter()
        .map(|split| {
            let holders = if split.holders.is_empty() {
                errmsg::NO_HOLDERS.to_string()
            } else {
                split.holders.join(", ")
            };
            format!(
                "{} would be at {} (the old rev is pinned by {holders})",
                split.repo.rsplit('/').next().unwrap_or(&split.repo),
                split.revs.join(", "),
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Whether git tracks `file` (relative to `root`).
fn git_tracks(root: &Path, file: &str) -> bool {
    crate::git::git(root)
        .args(["ls-files", "--error-unmatch", "--", file])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Put the saved unpatched Cargo.lock, resolved again for the manifests as
/// they are now, into the index in place of the working one, which stays as
/// it is. Returns the file staged, none when git does not
/// track Cargo.lock or no unpatched lock was saved.
fn stage_unpatched_lock(
    root: &Path,
    patch_file: &Path,
    local: &[(String, PathBuf)],
) -> Result<Vec<String>, Error> {
    let Some(saved) = saved_lock_path(root).filter(|p| p.exists()) else {
        return Ok(Vec::new());
    };
    if !git_tracks(root, "Cargo.lock") {
        return Ok(Vec::new());
    }
    refresh_saved_lock(root, patch_file, &saved, local)?;
    let git_out = |mut cmd: std::process::Command, what: &str| -> Result<String, Error> {
        let out = cmd.output().map_err(|e| io(what, e))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
        } else {
            Err(io(
                what,
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ))
        }
    };
    let mut hash = crate::git::git_staging(root);
    hash.args(["hash-object", "-w", "--"]).arg(&saved);
    let oid = git_out(hash, "git hash-object")?;
    let prefix = git_out(
        {
            let mut c = crate::git::git(root);
            c.args(["rev-parse", "--show-prefix"]);
            c
        },
        "git rev-parse",
    )?;
    let mut update = crate::git::git_staging(root);
    update.args([
        "update-index",
        "--cacheinfo",
        &format!("100644,{oid},{prefix}Cargo.lock"),
    ]);
    git_out(update, "git update-index")?;
    Ok(vec!["Cargo.lock".to_string()])
}

/// `git add` exactly `files` (relative to `root`).
fn git_add(root: &Path, files: &[String]) -> Result<(), Error> {
    let out = crate::git::git_staging(root)
        .args(["add", "--"])
        .args(files)
        .output()
        .map_err(|e| io("running git add", e))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(io(
            "git add",
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ))
    }
}

/// `path` relative to `root`, for display.
fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

/// What `update_pins` did.
enum Pinned {
    /// The manifests and the lock moved; the lock's new text, when there is one.
    Moved(Option<Vec<u8>>),
    /// The lock would hold these repositories at more than one rev where it
    /// held each at one: everything was put back.
    WouldSplit(Vec<Split>),
}

/// Write the new manifests and move Cargo.lock to them with `cargo update
/// -p` for each repinned package, resolving a repository from its local
/// checkout when it has commits its remote lacks. Everything is put back
/// when cargo refuses, or when the new lock would split a repository in
/// `moved` (canonical key to its new rev) that the old one held at one rev.
///
/// With local pins applied the lock must come out unpatched: the update runs
/// from the lock saved before the patch (`apply` keeps it for `clear`) with
/// the patch file taken away for the duration, so cargo resolves the pins and
/// not the checkouts. The patch file then goes back, and the saved lock
/// becomes the new unpatched one, so `clear` restores a lock that matches
/// the repinned manifests. The working lock is left unpatched; the next
/// cargo run, or `apply`, patches it again.
fn update_pins(
    root: &Path,
    patch_file: &Path,
    edits: &[(PathBuf, Vec<u8>, String)],
    packages: &BTreeMap<String, BTreeSet<String>>,
    moved: &BTreeMap<String, String>,
    local: &[(String, PathBuf)],
) -> Result<Pinned, Error> {
    let lock = root.join("Cargo.lock");
    let lock_before = fs::read(&lock).ok();
    let patch_before = fs::read(patch_file).ok();
    let saved = saved_lock_path(root).filter(|_| patch_before.is_some());
    let saved_before = saved.as_ref().and_then(|p| fs::read(p).ok());
    let restore_all = || {
        for (path, old, _) in edits {
            let _ = fs::write(path, old);
        }
        let _ = restore(&lock, lock_before.as_deref());
        let _ = restore(patch_file, patch_before.as_deref());
        if let Some(saved) = &saved {
            let _ = restore(saved, saved_before.as_deref());
        }
    };
    let put_back = |why: Error| {
        restore_all();
        why
    };
    for (path, _, new) in edits {
        fs::write(path, new).map_err(|e| put_back(io("writing a manifest", e)))?;
    }
    if lock_before.is_none() {
        return Ok(Pinned::Moved(None));
    }
    if patch_before.is_some() {
        if let Some(unpatched) = &saved_before {
            fs::write(&lock, unpatched).map_err(|e| put_back(io("writing Cargo.lock", e)))?;
        }
        fs::remove_file(patch_file).map_err(|e| put_back(io("setting the patch file aside", e)))?;
    }
    // Named by full package id where the lock holds the package at two revs:
    // a bare name is ambiguous to cargo then.
    let lock_bytes = fs::read(&lock).unwrap_or_default();
    let lock_text = String::from_utf8_lossy(&lock_bytes);
    let specs: Vec<String> = packages
        .iter()
        .flat_map(|(name, old_revs)| lock_specs(&lock_text, name, old_revs))
        .collect();
    let mut by_name: Vec<&str> = Vec::new();
    for spec in &specs {
        by_name.extend(["-p", spec]);
    }
    // A dependency added since the lock was written is not in it and `-p`
    // cannot name it: resolve the workspace for its manifests, then retry.
    // Not first: that would add the new rev beside the old and make a
    // package that other crates still hold at the old rev ambiguous for `-p`.
    if update_lock(root, local, &by_name).is_err() {
        update_failure(update_lock(root, local, &["--workspace"]))
            .and_then(|()| update_failure(update_lock(root, local, &by_name)))
            .map_err(&put_back)?;
    }
    let new_lock = fs::read(&lock).ok();
    if let Some(after) = &new_lock {
        let splits = lock_new_splits(&lock_text, &String::from_utf8_lossy(after), moved);
        if !splits.is_empty() {
            restore_all();
            return Ok(Pinned::WouldSplit(splits));
        }
    }
    if let Some(patch) = &patch_before {
        fs::write(patch_file, patch).map_err(|e| io("putting the patch file back", e))?;
    }
    if let (Some(saved), Some(new_lock), true) = (&saved, &new_lock, saved_before.is_some()) {
        fs::write(saved, new_lock).map_err(|e| io("saving Cargo.lock", e))?;
    }
    Ok(Pinned::Moved(new_lock))
}

/// `cargo update <args>` in `root`, resolving a repository from its local
/// checkout when it has commits its remote lacks. The error is cargo's stderr.
fn update_lock(root: &Path, local: &[(String, PathBuf)], args: &[&str]) -> Result<(), String> {
    let mut cmd = cargo();
    cmd.current_dir(root).arg("update").args(args);
    // libgit2 ignores `insteadOf`; the git CLI honours it.
    cmd.env("CARGO_NET_GIT_FETCH_WITH_CLI", "true");
    let first: usize = std::env::var("GIT_CONFIG_COUNT")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    for (i, (url, path)) in local.iter().enumerate() {
        cmd.env(
            format!("GIT_CONFIG_KEY_{}", first + i),
            format!("url.{}.insteadOf", path.display()),
        );
        cmd.env(format!("GIT_CONFIG_VALUE_{}", first + i), url);
    }
    cmd.env("GIT_CONFIG_COUNT", (first + local.len()).to_string());
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn update_failure(result: Result<(), String>) -> Result<(), Error> {
    result.map_err(|detail| Error::RepinLockFailed { detail })
}

/// Resolve the saved unpatched lock again for the manifests as they are now
/// (dependencies added or removed since it was saved), with the patch file set
/// aside so cargo resolves the pins and not the checkouts, and keep the result
/// as the saved lock. The working lock and the patch file are put back as they
/// were, whatever the outcome.
fn refresh_saved_lock(
    root: &Path,
    patch_file: &Path,
    saved: &Path,
    local: &[(String, PathBuf)],
) -> Result<(), Error> {
    let lock = root.join("Cargo.lock");
    let lock_before = fs::read(&lock).ok();
    let patch_before = fs::read(patch_file).ok();
    let unpatched = fs::read(saved).map_err(|e| io("reading the saved Cargo.lock", e))?;
    let resolved = fs::write(&lock, &unpatched)
        .map_err(|e| io("writing Cargo.lock", e))
        .and_then(|()| {
            fs::remove_file(patch_file).map_err(|e| io("setting the patch file aside", e))
        })
        .and_then(|()| update_failure(update_lock(root, local, &["--workspace"])))
        .and_then(|()| fs::read(&lock).map_err(|e| io("reading Cargo.lock", e)));
    let _ = restore(&lock, lock_before.as_deref());
    let _ = restore(patch_file, patch_before.as_deref());
    fs::write(saved, resolved?).map_err(|e| io("saving Cargo.lock", e))
}

// ---- apply: what to patch ----------------------------------------------------

/// Parsed `--pick` values.
struct Picks {
    /// Bare labels: each applies to the repositories it matches a checkout of.
    global: Vec<String>,
    /// `CRATE=LABEL`.
    by_crate: BTreeMap<String, String>,
    /// `REPO=LABEL`, keyed by the repository's name as given.
    by_repo: Vec<(String, String)>,
}

impl Picks {
    /// With `crates_pick_repos`, a `CRATE=LABEL` pick is the `REPO=LABEL`
    /// of the crate's repository; two picks that disagree are an error.
    fn new(raw: &[String], deps: &[GitDep], crates_pick_repos: bool) -> Result<Picks, Error> {
        let mut picks = Picks {
            global: Vec::new(),
            by_crate: BTreeMap::new(),
            by_repo: Vec::new(),
        };
        for p in raw {
            let Some((key, label)) = p.split_once('=') else {
                picks.global.push(p.clone());
                continue;
            };
            if let Some(dep) = deps.iter().find(|d| d.name == key) {
                if !crates_pick_repos {
                    picks.by_crate.insert(key.to_string(), label.to_string());
                    continue;
                }
                match picks.for_repo(&dep.url) {
                    Some(other) if other != label => {
                        return Err(Error::UnknownPick {
                            pick: p.clone(),
                            choices: " (another --pick chooses a different checkout of the same repository)".into(),
                        });
                    }
                    Some(_) => {}
                    None => picks.by_repo.push((
                        repo_name(&dep.url).unwrap_or_else(|| dep.url.clone()),
                        label.to_string(),
                    )),
                }
            } else if deps.iter().any(|d| names_repo(&d.url, key)) {
                picks.by_repo.push((key.to_string(), label.to_string()));
            } else {
                return Err(Error::UnknownSelection {
                    name: key.to_string(),
                });
            }
        }
        Ok(picks)
    }

    fn for_repo(&self, url: &str) -> Option<&str> {
        self.by_repo
            .iter()
            .find(|(key, _)| names_repo(url, key))
            .map(|(_, label)| label.as_str())
    }
}

/// One repository's git packages, as the project spells its URL.
#[derive(Clone)]
struct Repo {
    url: String,
    deps: Vec<GitDep>,
}

/// Which rule of the resolution order chose a checkout, first match wins:
/// an explicit pick; the checkout this worktree is already patched to; a
/// checkout on this worktree's own branch (pairing); the config's label for
/// this project, then for every project; the main checkout among only it and
/// its own linked worktrees; the only checkout there is.
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "kebab-case")]
enum Rule {
    Pick,
    Patch,
    Branch,
    ConfigProject,
    ConfigEveryProject,
    /// The main checkout, among only it and its own linked worktrees.
    Primary,
    OnlyCheckout,
    /// Chosen by the person at a prompt.
    Prompt,
}

/// What became of a repository's checkouts.
enum Choice {
    NoCheckout,
    Chosen(Checkout, Rule),
    Ambiguous(Vec<Checkout>),
}

#[derive(Serialize, Clone)]
struct PatchedRow {
    name: String,
    url: String,
    label: String,
    path: String,
    /// The rule of the resolution order that chose the checkout.
    rule: Rule,
    /// Set when the checkout's version is older than the pinned one.
    behind_pin: Option<BehindPin>,
}

/// A patched package whose checkout is older than the version pinned in
/// Cargo.lock before patching.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
struct BehindPin {
    pinned: String,
    checkout: String,
}

#[derive(Serialize, Clone)]
struct KeptRow {
    name: String,
    url: String,
    /// `no-checkout`, `not-in-checkout` (named), `not-selected`, or
    /// `ambiguous` (several checkouts and nothing chose: skipped).
    reason: &'static str,
    /// For `ambiguous`, the label of every candidate checkout.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    checkouts: Vec<String>,
    #[serde(skip)]
    label: Option<String>,
}

#[derive(Serialize)]
struct ApplyReport {
    dry_run: bool,
    written: Option<String>,
    patched: Vec<PatchedRow>,
    kept: Vec<KeptRow>,
    /// The patch file's text, or null when there is nothing to patch.
    patch: Option<String>,
    /// The config files apply edits (or, in a dry run, would): the
    /// optional include in `.cargo/config.toml`, the `.gitignore` entry.
    config_edits: Vec<&'static str>,
    #[serde(skip)]
    note: Option<&'static str>,
    /// Nothing to act on: no name given, and neither the config nor this
    /// worktree's patch names a dependency of the project.
    #[serde(skip)]
    idle: bool,
}

impl View for ApplyReport {
    const TYPE: &'static str = "local-pins.cli.v1.Apply";
}

impl Render for ApplyReport {
    fn json(&self) -> impl Serialize + '_ {
        self
    }

    fn text(&self, out: &mut dyn Write) -> io::Result<()> {
        if let Some(note) = self.note {
            writeln!(out, "{note}")?;
        }
        for p in &self.patched {
            writeln!(out, "patch  {} -> {} ({})", p.name, p.label, p.path)?;
            if let Some(b) = &p.behind_pin {
                writeln!(
                    out,
                    "warn   {} {} at {} {} {}",
                    p.name,
                    b.checkout,
                    p.label,
                    errmsg::BEHIND_PIN,
                    b.pinned
                )?;
            }
        }
        let mut skipped: Vec<(&str, Vec<&str>, &[String])> = Vec::new();
        for k in self.kept.iter().filter(|k| k.reason == "ambiguous") {
            match skipped.iter_mut().find(|(url, ..)| *url == k.url) {
                Some((_, crates, _)) => crates.push(&k.name),
                None => skipped.push((&k.url, vec![&k.name], &k.checkouts)),
            }
        }
        for (url, crates, checkouts) in skipped {
            writeln!(
                out,
                "skip   {} (crates {}; {}): {}",
                repo_name(url).unwrap_or_else(|| url.to_string()),
                crates.join(", "),
                errmsg::SKIPPED_AMBIGUOUS,
                checkouts.join(", ")
            )?;
        }
        for k in self.kept.iter().filter(|k| k.reason != "ambiguous") {
            match (k.reason, &k.label) {
                ("not-in-checkout", Some(label)) => {
                    writeln!(out, "keep   {} (not found in {label})", k.name)?
                }
                ("not-selected", _) => writeln!(out, "keep   {} (not selected)", k.name)?,
                _ => writeln!(out, "keep   {} (no local checkout of {})", k.name, k.url)?,
            }
        }
        for edit in &self.config_edits {
            let what = match *edit {
                CARGO_CONFIG => errmsg::INCLUDE_ADDED,
                _ => errmsg::GITIGNORE_ADDED,
            };
            if self.written.is_some() {
                writeln!(out, "note   {what}")?;
            } else {
                writeln!(out, "note   would have {what}")?;
            }
        }
        match (&self.written, &self.patch) {
            (Some(path), _) => writeln!(out, "wrote {path}")?,
            (None, Some(patch)) => write!(out, "\n{patch}")?,
            (None, None) => {}
        }
        Ok(())
    }
}

fn run_apply(args: &ApplyArgs, voice: &Voice) -> Result<(), Failure> {
    if args.reapply {
        reapply(args);
        return Ok(());
    }
    emit(voice, &plan_apply(args)?)
}

/// The hook form of apply: patches the target set (the config's dependencies
/// for this project, and those this worktree's patch already holds), so a
/// fresh worktree with no patch file gets its pins. Nothing said when it
/// works; one stderr line for what it cannot do or has nothing to do; never a
/// failure (a git hook that blocks or fails is worse than a stale patch).
fn reapply(args: &ApplyArgs) {
    match plan_apply(args) {
        Ok(report) if report.idle => eprintln!("local-pins: {}", errmsg::NOTHING_TO_DO),
        Ok(_) => {}
        Err(failure) => {
            let catalog = Catalog::en_us(&[EN_US, companion::EN_US]).expect("the catalogs load");
            let message = catalog.message(&*failure.cause);
            eprintln!(
                "local-pins: not re-applied: {}",
                message.split_whitespace().collect::<Vec<_>>().join(" ")
            );
        }
    }
}

fn plan_apply(args: &ApplyArgs) -> Result<ApplyReport, Failure> {
    let root = workspace_root()?;
    let patch_file = root.join(".cargo").join(PATCH_FILE);
    let deps = project_git_deps(&root, &patch_file)?;
    let mut report = ApplyReport {
        dry_run: args.dry_run,
        written: None,
        patched: Vec::new(),
        kept: Vec::new(),
        patch: None,
        config_edits: Vec::new(),
        note: None,
        idle: false,
    };
    if deps.is_empty() {
        report.note = Some("no git dependencies: nothing to patch");
        return Ok(report);
    }

    let interactive = !args.reapply && io::stdin().is_terminal();
    let consumer = Consumer::read(&root)?;
    let patch_text = fs::read_to_string(&patch_file).unwrap_or_default();
    let applied = applied_paths(&patch_text);
    let in_patch = patched(&patch_text);
    let Resolved {
        index,
        picks,
        mut choices,
        kept: not_selected,
        idle,
        ..
    } = resolve(
        &deps,
        &Request {
            names: &args.names,
            search: &args.search,
            pick: &args.pick,
            applied: &applied,
            prompt: interactive,
            crates_pick_repos: false,
            consumer: &consumer,
            patched: &in_patch,
            everything_unconfigured: !args.reapply,
        },
    )?;
    report.kept.extend(not_selected);
    report.idle = idle;
    if args.reapply {
        for line in skip_ambiguous(&mut choices, &picks) {
            eprintln!("{line}");
        }
    }
    // A plain run in an unconfigured project offers every dependency: one
    // that nothing decides is skipped, named with its checkouts, rather than
    // failing the rest. A dependency named, configured or patched here was
    // asked for, and stays refused.
    let skip_undecided =
        args.names.is_empty() && !args.reapply && consumer.labels.is_empty() && in_patch.is_empty();
    let ambiguous = ambiguous_lines(&choices, &picks);
    if !ambiguous.is_empty() && !skip_undecided {
        return Err(Error::AmbiguousCheckout { choices: ambiguous }.into());
    }

    let mut patches = Vec::new();
    for (repo, choice) in &choices {
        let candidates = index.lookup(&repo.url);
        for dep in &repo.deps {
            let checkout = match picks.by_crate.get(&dep.name) {
                Some(pick) => match select(candidates, Some(pick)) {
                    Selection::One(c) => Some((c.clone(), Rule::Pick)),
                    Selection::None => None,
                    Selection::Ambiguous(_) | Selection::UnknownPick => {
                        return Err(Error::UnknownPick {
                            pick: format!("{}={pick}", dep.name),
                            choices: labels_of(candidates),
                        }
                        .into());
                    }
                },
                None => match choice {
                    Choice::Chosen(c, rule) => Some((c.clone(), *rule)),
                    Choice::Ambiguous(list) => {
                        report.kept.push(KeptRow {
                            checkouts: list.iter().map(|c| c.label.clone()).collect(),
                            ..kept(dep, "ambiguous", None)
                        });
                        continue;
                    }
                    Choice::NoCheckout => None,
                },
            };
            let Some((checkout, rule)) = checkout else {
                report.kept.push(kept(dep, "no-checkout", None));
                continue;
            };
            match find_package(&checkout.path, &dep.name) {
                Some(path) => {
                    report.patched.push(PatchedRow {
                        name: dep.name.clone(),
                        url: dep.url.clone(),
                        label: checkout.label.clone(),
                        path: path.display().to_string(),
                        rule,
                        behind_pin: None,
                    });
                    patches.push(Patch {
                        url: dep.url.clone(),
                        name: dep.name.clone(),
                        path,
                    });
                }
                None => report
                    .kept
                    .push(kept(dep, "not-in-checkout", Some(&checkout.label))),
            }
        }
    }
    report.kept.sort_by(|a, b| a.name.cmp(&b.name));
    report.patched.sort_by(|a, b| a.name.cmp(&b.name));
    if patches.is_empty() {
        report.note = Some("nothing to patch");
        return Ok(report);
    }
    let text = render_patch(&patches);
    report.patch = Some(text.clone());
    report.config_edits = config_edits(&root)?
        .into_iter()
        .map(|(name, _, _)| name)
        .collect();
    if args.dry_run {
        return Ok(report);
    }
    if !args.yes && !args.reapply {
        if !interactive {
            report.dry_run = true;
            eprintln!(
                "not a terminal: nothing written; rerun with --yes to write {}",
                patch_file.display()
            );
            return Ok(report);
        }
        let go = dialoguer::Confirm::new()
            .with_prompt(format!("Write {}?", patch_file.display()))
            .default(true)
            .interact()
            .map_err(|e| io("asking", e))?;
        if !go {
            report.dry_run = true;
            return Ok(report);
        }
    }
    let behind = write(&root, &patch_file, &text, &patches)?;
    for row in &mut report.patched {
        row.behind_pin = behind.get(&row.name).cloned();
    }
    report.written = Some(patch_file.display().to_string());
    Ok(report)
}

/// What a command's arguments select and how they choose among checkouts.
struct Request<'a> {
    names: &'a [String],
    search: &'a SearchArgs,
    pick: &'a [String],
    /// Directories this worktree's patch file already points into: the
    /// checkout a repository is already patched to is kept (rule 2).
    applied: &'a [PathBuf],
    /// Ask on a terminal which checkout, when several remain.
    prompt: bool,
    /// A `CRATE=LABEL` pick chooses the checkout of the crate's whole
    /// repository (a pin is one rev per repository).
    crates_pick_repos: bool,
    /// This worktree: its branch (for pairing) and what the config says.
    consumer: &'a Consumer,
    /// The packages this worktree's patch holds: with the config's, the
    /// target set when no name is given.
    patched: &'a [GitDep],
    /// With no name, no config entry and no patch, act on every dependency
    /// (a first `cargo local-pins` in a project) rather than on none.
    everything_unconfigured: bool,
}

/// The repositories a command works on and the checkouts chosen for them.
struct Resolved {
    index: Index,
    search: Search,
    /// How far a walk up went, and whether it went all the way.
    reached: Option<PathBuf>,
    complete: bool,
    picks: Picks,
    choices: Vec<(Repo, Choice)>,
    /// Packages the names left out.
    kept: Vec<KeptRow>,
    /// No name was given and nothing is in the target set.
    idle: bool,
}

/// The config's label for `repo`, by its repository name or any of its crates.
fn label_for<'c>(
    repo: &Repo,
    labels: &'c BTreeMap<String, config::Label>,
) -> Option<&'c config::Label> {
    labels
        .iter()
        .find(|(key, _)| names_repo(&repo.url, key) || repo.deps.iter().any(|d| d.name == **key))
        .map(|(_, label)| label)
}

/// Select the packages the command acts on (the names, else the target set),
/// group them by repository, and choose each repository's checkout by the
/// resolution order. A repository still ambiguous (nothing in the order
/// chose, no terminal to ask) stays `Choice::Ambiguous`.
fn resolve(deps: &[GitDep], sel: &Request) -> Result<Resolved, Error> {
    for name in sel.names {
        if !deps
            .iter()
            .any(|d| d.name == *name || names_repo(&d.url, name))
        {
            return Err(Error::UnknownSelection { name: name.clone() });
        }
    }
    let named = !sel.names.is_empty();
    let configured = !sel.consumer.labels.is_empty() || !sel.patched.is_empty();
    let selected = |d: &GitDep| {
        if named {
            sel.names
                .iter()
                .any(|n| d.name == *n || names_repo(&d.url, n))
        } else if configured {
            let patched = sel
                .patched
                .iter()
                .any(|p| p.name == d.name && canonical(&p.url) == canonical(&d.url));
            let labelled = sel
                .consumer
                .labels
                .keys()
                .any(|k| d.name == *k || names_repo(&d.url, k));
            patched || labelled
        } else {
            sel.everything_unconfigured
        }
    };
    let picks = Picks::new(sel.pick, deps, sel.crates_pick_repos)?;

    let mut kept = Vec::new();
    let mut repos: BTreeMap<String, Repo> = BTreeMap::new();
    for dep in deps {
        if !selected(dep) {
            kept.push(self::kept(dep, "not-selected", None));
            continue;
        }
        let key = canonical(&dep.url).unwrap_or_else(|| dep.url.clone());
        repos
            .entry(key)
            .or_insert_with(|| Repo {
                url: dep.url.clone(),
                deps: Vec::new(),
            })
            .deps
            .push(dep.clone());
    }
    let idle = !named && repos.is_empty();

    let search = search_plan(sel.search, &sel.consumer.root)?;
    let context_of = |repo: &Repo| Context {
        applied: sel.applied,
        branch: sel.consumer.branch.as_deref(),
        label: label_for(repo, &sel.consumer.labels),
    };
    let walked = locate(&search, &repos, &picks, &context_of);
    let (reached, complete) = (walked.reached, walked.complete);
    let index = Index::new(walked.found);
    let mut used_global: BTreeSet<&str> = BTreeSet::new();
    let mut choices: Vec<(Repo, Choice)> = Vec::new();
    for repo in repos.values() {
        let candidates = index.lookup(&repo.url);
        let context = context_of(repo);
        let choice = choose(repo, candidates, &picks, &context, &mut used_global)?;
        choices.push((repo.clone(), choice));
    }
    if let Some(unused) = picks
        .global
        .iter()
        .find(|p| !used_global.contains(p.as_str()))
    {
        let mut labels: Vec<&str> = repos
            .values()
            .flat_map(|repo| index.lookup(&repo.url))
            .map(|c| c.label.as_str())
            .collect();
        labels.sort_unstable();
        labels.dedup();
        return Err(Error::UnknownPick {
            pick: unused.clone(),
            choices: format!(" (checkouts: {})", labels.join(", ")),
        });
    }

    if sel.prompt {
        for (repo, choice) in &mut choices {
            let Choice::Ambiguous(list) = choice else {
                continue;
            };
            if undecided(repo, &picks).is_empty() {
                continue;
            }
            *choice = Choice::Chosen(prompt_checkout(repo, list)?, Rule::Prompt);
        }
    }
    Ok(Resolved {
        index,
        search,
        reached,
        complete,
        picks,
        choices,
        kept,
        idle,
    })
}

/// The checkouts of `repos` that `search` finds. A walk up keeps going
/// outward while any repository's checkouts leave its choice undecided, so a
/// nearer crowd of worktrees never hides the checkout the order would pick
/// farther up; it stops once every repository is decided, or at the home.
fn locate<'a>(
    search: &Search,
    repos: &BTreeMap<String, Repo>,
    picks: &Picks,
    context_of: &dyn Fn(&Repo) -> Context<'a>,
) -> Walked {
    let settled = |found: &[Checkout]| {
        let index = Index::new(found.to_vec());
        repos
            .values()
            .all(|repo| decided(repo, index.lookup(&repo.url), picks, &context_of(repo)))
    };
    search.scan_for(repos.is_empty(), &settled)
}

/// Whether `candidates` already settle which checkout `repo` gets: the order
/// picks one. Several candidates it cannot tell apart, none at all, or a
/// pick that names none of them (a nearer search may not have reached it yet)
/// leave it open.
fn decided(repo: &Repo, candidates: &[Checkout], picks: &Picks, context: &Context) -> bool {
    let mut scratch = BTreeSet::new();
    matches!(
        choose(repo, candidates, picks, context, &mut scratch),
        Ok(Choice::Chosen(..))
    )
}

/// Take out of `choices` each repository the order left ambiguous (a hook
/// must not prompt or fail), and say each in one line.
fn skip_ambiguous(choices: &mut Vec<(Repo, Choice)>, picks: &Picks) -> Vec<String> {
    let mut lines = Vec::new();
    choices.retain(|(repo, choice)| {
        let Choice::Ambiguous(list) = choice else {
            return true;
        };
        if undecided(repo, picks).is_empty() {
            return true;
        }
        let labels: Vec<&str> = list.iter().map(|c| c.label.as_str()).collect();
        lines.push(format!(
            "local-pins: skipped {} ({}): {}",
            repo_name(&repo.url).unwrap_or_else(|| repo.url.clone()),
            errmsg::SKIPPED_AMBIGUOUS,
            labels.join(", ")
        ));
        false
    });
    lines
}

/// The crates of `repo` with no `CRATE=` pick of their own.
fn undecided<'r>(repo: &'r Repo, picks: &Picks) -> Vec<&'r str> {
    repo.deps
        .iter()
        .filter(|d| !picks.by_crate.contains_key(&d.name))
        .map(|d| d.name.as_str())
        .collect()
}

/// One `\n  ...` line per repository still ambiguous for a crate with no
/// pick of its own; empty when none is.
fn ambiguous_lines(choices: &[(Repo, Choice)], picks: &Picks) -> String {
    let mut lines = String::new();
    for (repo, choice) in choices {
        let Choice::Ambiguous(list) = choice else {
            continue;
        };
        let undecided = undecided(repo, picks);
        if undecided.is_empty() {
            continue;
        }
        let labels: Vec<&str> = list.iter().map(|c| c.label.as_str()).collect();
        lines.push_str(&format!(
            "\n  {} ({}; crates {}): {}",
            repo_name(&repo.url).unwrap_or_else(|| repo.url.clone()),
            repo.url,
            undecided.join(", "),
            labels.join(", ")
        ));
    }
    lines
}

fn kept(dep: &GitDep, reason: &'static str, label: Option<&str>) -> KeptRow {
    KeptRow {
        name: dep.name.clone(),
        url: dep.url.clone(),
        reason,
        checkouts: Vec::new(),
        label: label.map(str::to_string),
    }
}

fn labels_of(candidates: &[Checkout]) -> String {
    let labels: Vec<&str> = candidates.iter().map(|c| c.label.as_str()).collect();
    format!(" (checkouts: {})", labels.join(", "))
}

/// What the order knows about this worktree.
struct Context<'a> {
    applied: &'a [PathBuf],
    /// This worktree's branch; `None` when HEAD is detached.
    branch: Option<&'a str>,
    label: Option<&'a config::Label>,
}

/// A repository's checkout, by the resolution order, first match winning:
/// (1) its `REPO=` pick, else the first bare pick that matches one of its
/// checkouts; (2) the checkout this worktree is already patched to; (3) the
/// checkout on this worktree's own branch (two of them are ambiguous);
/// (4) the config's label for this project, then for every project; (5) the
/// main checkout, when the rest are its own linked worktrees; (6) the only
/// checkout; else ambiguous.
fn choose<'p>(
    repo: &Repo,
    candidates: &[Checkout],
    picks: &'p Picks,
    context: &Context,
    used_global: &mut BTreeSet<&'p str>,
) -> Result<Choice, Error> {
    if candidates.is_empty() {
        return Ok(Choice::NoCheckout);
    }
    let pick = match picks.for_repo(&repo.url) {
        Some(own) => Some(own),
        None => {
            let matching = picks
                .global
                .iter()
                .find(|p| !select::matching(candidates, p).is_empty());
            if let Some(p) = matching {
                used_global.insert(p.as_str());
            }
            matching.map(String::as_str)
        }
    };
    let mut list: Vec<Checkout> = candidates.to_vec();
    if pick.is_some() {
        match select(candidates, pick) {
            Selection::None => return Ok(Choice::NoCheckout),
            Selection::One(c) => return Ok(Choice::Chosen(c.clone(), Rule::Pick)),
            Selection::Ambiguous(narrowed) => list = narrowed.into_iter().cloned().collect(),
            Selection::UnknownPick => {
                return Err(Error::UnknownPick {
                    pick: pick.unwrap_or_default().to_string(),
                    choices: labels_of(candidates),
                });
            }
        }
    }
    let refs: Vec<&Checkout> = list.iter().collect();
    if let Some(c) = already_patched(&refs, context.applied) {
        return Ok(Choice::Chosen(c.clone(), Rule::Patch));
    }
    if let Some(branch) = context.branch {
        let mut paired: Vec<Checkout> = list
            .iter()
            .filter(|c| branch_of(&c.path).as_deref() == Some(branch))
            .cloned()
            .collect();
        match paired.len() {
            0 => {}
            1 => return Ok(Choice::Chosen(paired.remove(0), Rule::Branch)),
            _ => return Ok(Choice::Ambiguous(paired)),
        }
    }
    if let Some(label) = context.label {
        let mut matched: Vec<Checkout> = select::matching(&list, &label.label)
            .into_iter()
            .cloned()
            .collect();
        let rule = match label.from {
            Entry::Project => Rule::ConfigProject,
            Entry::EveryProject => Rule::ConfigEveryProject,
        };
        match matched.len() {
            0 => {}
            1 => return Ok(Choice::Chosen(matched.remove(0), rule)),
            _ => list = matched,
        }
    }
    if let Some(main) = primary_among(&list) {
        return Ok(Choice::Chosen(main.clone(), Rule::Primary));
    }
    Ok(if list.len() == 1 {
        Choice::Chosen(list.remove(0), Rule::OnlyCheckout)
    } else {
        Choice::Ambiguous(list)
    })
}

/// The main checkout of `list`, when `list` is exactly one main checkout and
/// linked worktrees of it: a crowd of worktrees beside the repository they
/// branch from is not a choice between repositories.
fn primary_among(list: &[Checkout]) -> Option<&Checkout> {
    if list.len() < 2 {
        return None;
    }
    let mut mains = list.iter().filter(|c| c.path.join(".git").is_dir());
    let main = mains.next()?;
    if mains.next().is_some() {
        return None;
    }
    let main_git = fs::canonicalize(main.path.join(".git")).ok()?;
    list.iter()
        .filter(|c| c.path != main.path)
        .all(|c| common_git_dir(&c.path).as_deref() == Some(main_git.as_path()))
        .then_some(main)
}

/// The repository directory a linked worktree at `path` shares: its `.git`
/// file names the worktree's own git directory, whose `commondir` names the
/// shared one. None for anything else (a main checkout, a submodule).
fn common_git_dir(path: &Path) -> Option<PathBuf> {
    let dot_git = fs::read_to_string(path.join(".git")).ok()?;
    let own = dot_git.trim().strip_prefix("gitdir:")?.trim();
    let own = path.join(own);
    let common = fs::read_to_string(own.join("commondir")).ok()?;
    fs::canonicalize(own.join(common.trim())).ok()
}

/// The one of `list` an `applied` path is inside, when exactly one is.
fn already_patched<'c>(list: &[&'c Checkout], applied: &[PathBuf]) -> Option<&'c Checkout> {
    let mut inside = list
        .iter()
        .filter(|c| applied.iter().any(|p| p.starts_with(&c.path)));
    let first = inside.next()?;
    inside.next().is_none().then_some(*first)
}

fn prompt_checkout(repo: &Repo, list: &[Checkout]) -> Result<Checkout, Error> {
    let items: Vec<String> = list
        .iter()
        .map(|c| format!("{}  ({})", c.label, c.path.display()))
        .collect();
    let name = repo_name(&repo.url).unwrap_or_else(|| repo.url.clone());
    let i = dialoguer::Select::new()
        .with_prompt(format!(
            "Several checkouts of {name} ({}); patch with",
            repo.url
        ))
        .items(&items)
        .default(0)
        .interact()
        .map_err(|e| io("asking", e))?;
    Ok(list[i].clone())
}

// ---- apply: writing ----------------------------------------------------------

/// Write the patch file, the include and the gitignore entry, then confirm
/// cargo resolves every patched package from its checkout. On failure the
/// previous patch file and Cargo.lock are put back. Returns the patched
/// packages whose checkout is behind the version pinned before patching.
fn write(
    root: &Path,
    patch_file: &Path,
    text: &str,
    patches: &[Patch],
) -> Result<BTreeMap<String, BehindPin>, Error> {
    let lock = root.join("Cargo.lock");
    let previous = fs::read(patch_file).ok();
    let previous_lock = fs::read(&lock).ok();
    // The pins: the lock from before the first patch, else the current one.
    let pinned = saved_lock_path(root)
        .and_then(|saved| fs::read(saved).ok())
        .or_else(|| previous_lock.clone())
        .map(|bytes| locked_git_versions(&String::from_utf8_lossy(&bytes)))
        .unwrap_or_default();
    fs::create_dir_all(patch_file.parent().unwrap_or(root))
        .map_err(|e| io("creating .cargo", e))?;
    fs::write(patch_file, text).map_err(|e| io("writing the patch file", e))?;
    info!(message = logmsg::PATCH_WRITTEN, path = %patch_file.display());

    let verified = ensure_include_and_ignore(root).and_then(|()| verify(patches));
    let resolved = match verified {
        Ok(resolved) => resolved,
        Err(e) => {
            restore(patch_file, previous.as_deref())
                .map_err(|e| io("restoring the patch file", e))?;
            restore(&lock, previous_lock.as_deref()).map_err(|e| io("restoring Cargo.lock", e))?;
            return Err(e);
        }
    };
    // Keep the lock from before the patch, for `clear`: the first patch's,
    // and a later one when a checkout or merge brought in an unpatched lock.
    if let (Some(bytes), Some(saved)) = (&previous_lock, saved_lock_path(root))
        && ((previous.is_none() && !saved.exists()) || unpatched_for(bytes, patches))
    {
        fs::create_dir_all(saved.parent().unwrap_or(root))
            .map_err(|e| io("saving Cargo.lock", e))?;
        fs::write(&saved, bytes).map_err(|e| io("saving Cargo.lock", e))?;
    }
    Ok(behind_pin(&pinned, &resolved))
}

/// Whether `lock` still takes every patched package from git: a lock no
/// patch has rewritten.
fn unpatched_for(lock: &[u8], patches: &[Patch]) -> bool {
    let from_git = locked_git_versions(&String::from_utf8_lossy(lock));
    !patches.is_empty() && patches.iter().all(|p| from_git.contains_key(&p.name))
}

/// The packages of `resolved` (name to the checkout's version) older than
/// their `pinned` version. A version either side that is not semver is not
/// compared.
fn behind_pin(
    pinned: &BTreeMap<String, String>,
    resolved: &BTreeMap<String, String>,
) -> BTreeMap<String, BehindPin> {
    resolved
        .iter()
        .filter_map(|(name, checkout)| {
            let pin = pinned.get(name)?;
            let older =
                semver::Version::parse(checkout).ok()? < semver::Version::parse(pin).ok()?;
            older.then(|| {
                (
                    name.clone(),
                    BehindPin {
                        pinned: pin.clone(),
                        checkout: checkout.clone(),
                    },
                )
            })
        })
        .collect()
}

/// Put `path` back as it was: its old bytes, or absent.
fn restore(path: &Path, old: Option<&[u8]>) -> std::io::Result<()> {
    match old {
        Some(bytes) => fs::write(path, bytes),
        None if path.exists() => fs::remove_file(path),
        None => Ok(()),
    }
}

const CARGO_CONFIG: &str = ".cargo/config.toml";
const GITIGNORE: &str = ".gitignore";

/// The config files apply must change, each with its new text: the
/// optional include in `.cargo/config.toml`, the `.gitignore` entry.
fn config_edits(root: &Path) -> Result<Vec<(&'static str, PathBuf, String)>, Error> {
    let mut edits = Vec::new();
    let config = root.join(CARGO_CONFIG);
    let existing = fs::read_to_string(&config).ok();
    let updated =
        cargo_config::ensure_include(existing.as_deref()).map_err(|e| Error::BadCargoConfig {
            detail: e.to_string(),
        })?;
    if let Some(text) = updated {
        edits.push((CARGO_CONFIG, config, text));
    }
    let ignore = root.join(GITIGNORE);
    if let Some(text) = gitignore::ensure_ignored(fs::read_to_string(&ignore).ok().as_deref()) {
        edits.push((GITIGNORE, ignore, text));
    }
    Ok(edits)
}

/// Make the edits, and say in one line which tracked files they changed: the
/// edit shows in `git status` of a repository that never asked for it.
fn ensure_include_and_ignore(root: &Path) -> Result<(), Error> {
    let mut edited_tracked: Vec<&str> = Vec::new();
    let mut made = Vec::new();
    for (name, path, text) in config_edits(root)? {
        let before = fs::read_to_string(&path).ok();
        let tracked = before.is_some() && git_tracks(root, name);
        fs::write(&path, &text).map_err(|e| io(&format!("writing {name}"), e))?;
        if tracked {
            edited_tracked.push(name);
        }
        made.push((name, before, text));
    }
    if !made.is_empty() {
        record_config_edits(root, made)?;
    }
    if !edited_tracked.is_empty() {
        eprintln!(
            "local-pins: {}: {}",
            errmsg::EDITED_TRACKED,
            edited_tracked.join(", ")
        );
    }
    Ok(())
}

/// Confirm cargo resolves every patch from its checkout. A patch cargo
/// leaves unused because Cargo.lock still names the pinned version (the
/// checkout's version has moved) gets one `cargo update -p` for its
/// packages, so the lock follows the patch; one still unused after that
/// cannot be used and fails. Returns each patched package's resolved version.
fn verify(patches: &[Patch]) -> Result<BTreeMap<String, String>, Error> {
    let as_unused = |e| match e {
        Error::CargoMetadataFailed { detail } => Error::PatchNotUsed { detail },
        other => other,
    };
    let mut meta = metadata(&[]).map_err(as_unused)?;
    let unused = unused_patches(&meta.stderr);
    if !unused.is_empty() {
        update(&unused)?;
        meta = metadata(&[]).map_err(as_unused)?;
    }
    let still: Vec<&str> = meta
        .stderr
        .lines()
        .filter(|l| l.contains(UNUSED_PATCH_WARNING))
        .collect();
    if !still.is_empty() {
        return Err(Error::PatchNotUsed {
            detail: still.join("\n"),
        });
    }
    let json: serde_json::Value =
        serde_json::from_str(&meta.json).map_err(|e| Error::BadMetadata {
            detail: e.to_string(),
        })?;
    let packages = json["packages"].as_array().cloned().unwrap_or_default();
    let mut versions = BTreeMap::new();
    for p in patches {
        let resolved = packages.iter().find(|pkg| {
            pkg["name"] == p.name.as_str()
                && pkg["source"].is_null()
                && pkg["manifest_path"]
                    .as_str()
                    .and_then(|m| Path::new(m).parent())
                    .is_some_and(|dir| same_dir(dir, &p.path))
        });
        let Some(pkg) = resolved else {
            return Err(Error::PatchNotUsed {
                detail: format!("{} at {}", p.name, p.path.display()),
            });
        };
        if let Some(v) = pkg["version"].as_str() {
            versions.insert(p.name.clone(), v.to_string());
        }
    }
    Ok(versions)
}

/// The package names cargo's "patch `NAME vX (PATH)` was not used" warnings
/// name.
fn unused_patches(stderr: &str) -> Vec<String> {
    stderr
        .lines()
        .filter(|l| l.contains(UNUSED_PATCH_WARNING))
        .filter_map(|l| l.split('`').nth(1)?.split(' ').next().map(str::to_string))
        .collect()
}

/// `cargo update -p NAME...`: re-resolve those packages under the patch.
/// A refusal is left to the verification after it to report.
fn update(names: &[String]) -> Result<(), Error> {
    let mut cmd = cargo();
    cmd.arg("update");
    for name in names {
        cmd.args(["-p", name]);
    }
    cmd.output().map_err(|e| io("running cargo update", e))?;
    Ok(())
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

#[cfg(test)]
mod tests {
    use super::{
        BehindPin, Context, Picks, RepinRow, Repo, behind_pin, config, locate, moved_pin_lines,
    };
    use crate::config::Entry;
    use crate::scan::Search;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn test_behind_pin_names_only_older_checkouts() {
        let pinned = map(&[("old", "0.1.2"), ("same", "1.0.0"), ("new", "0.1.0")]);
        let resolved = map(&[("old", "0.1.1"), ("same", "1.0.0"), ("new", "0.2.0")]);

        let got = behind_pin(&pinned, &resolved);

        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(
            got["old"],
            BehindPin {
                pinned: "0.1.2".into(),
                checkout: "0.1.1".into()
            }
        );
    }

    #[test]
    fn test_behind_pin_skips_unpinned_and_non_semver() {
        let pinned = map(&[("odd", "x.y")]);
        let resolved = map(&[("odd", "0.1.0"), ("local-only", "0.0.1")]);

        assert!(behind_pin(&pinned, &resolved).is_empty());
    }

    // ---- the walk keeps going while the choice is open ----------------------

    const DEP_URL: &str = "https://x.example/dep.git";

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    /// A checkout of the dependency at `dir`, on `branch`.
    fn dep_checkout(dir: &Path, branch: &str) {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q", "-b", branch]);
        git(dir, &["remote", "add", "origin", DEP_URL]);
    }

    /// home/ws/worktrees holds `n` checkouts on branches `wt-<i>`, and the
    /// primary at home/dep is on `main`; the walk starts at home/ws/project.
    fn layout(n: usize) -> (tempfile::TempDir, PathBuf, Search) {
        let tmp = tempfile::TempDir::new().unwrap();
        let home = tmp.path().canonicalize().unwrap().join("home");
        std::fs::create_dir_all(home.join("ws/project")).unwrap();
        for i in 0..n {
            dep_checkout(
                &home.join(format!("ws/worktrees/dep--wt-{i}")),
                &format!("wt-{i}"),
            );
        }
        dep_checkout(&home.join("dep"), "main");
        let search = Search::WalkUp {
            from: home.join("ws/project"),
            to: home.clone(),
        };
        (tmp, home, search)
    }

    /// The sorted labels the walk found for the dependency, given the
    /// consumer's branch and the config's label.
    fn walked_labels(search: &Search, branch: Option<&str>, label: Option<&str>) -> Vec<String> {
        let repo = Repo {
            url: DEP_URL.into(),
            deps: Vec::new(),
        };
        let repos = std::collections::BTreeMap::from([(
            crate::gitremote::canonical(DEP_URL).unwrap(),
            repo,
        )]);
        let picks = Picks::new(&[], &[], false).unwrap();
        let label = label.map(|l| config::Label {
            label: l.into(),
            from: Entry::Project,
        });
        let context_of = |_: &Repo| Context {
            applied: &[],
            branch,
            label: label.as_ref(),
        };
        let mut labels: Vec<String> = locate(search, &repos, &picks, &context_of)
            .found
            .into_iter()
            .map(|c| c.label)
            .collect();
        labels.sort();
        labels
    }

    #[test]
    fn test_moved_pin_lines_says_a_pin_moved_in_several_manifests_once() {
        let row = |file: &str, package: &str| RepinRow {
            file: file.into(),
            package: package.into(),
            old: "0123456789abcdef".into(),
            new: "fedcba9876543210".into(),
        };

        let lines = moved_pin_lines(&[row("a/Cargo.toml", "dep"), row("b/Cargo.toml", "dep")]);

        assert_eq!(lines, ["local-pins: repinned dep 01234567 -> fedcba98"]);
    }

    #[test]
    fn test_locate_walks_past_ambiguous_worktrees_to_the_labelled_primary() {
        let (_tmp, _home, search) = layout(3);

        let labels = walked_labels(&search, Some("no-checkout-has-this"), Some("main"));

        assert!(labels.contains(&"dep".to_string()), "{labels:?}");
    }

    #[test]
    fn test_locate_stops_when_a_nearer_worktree_pairs_by_branch() {
        let (_tmp, _home, search) = layout(3);

        let labels = walked_labels(&search, Some("wt-1"), Some("main"));

        assert!(!labels.contains(&"dep".to_string()), "{labels:?}");
        assert!(
            labels.contains(&"ws/worktrees/dep--wt-1".to_string()),
            "{labels:?}"
        );
    }

    #[test]
    fn test_locate_covers_the_whole_home_when_it_stays_ambiguous() {
        let (_tmp, _home, search) = layout(2);

        let labels = walked_labels(&search, Some("no-checkout-has-this"), None);

        assert_eq!(labels.len(), 3, "{labels:?}");
    }

    #[test]
    fn test_locate_never_leaves_the_home() {
        let (tmp, home, _) = layout(2);
        dep_checkout(&tmp.path().join("outside"), "main");
        let search = Search::WalkUp {
            from: home.join("ws/project"),
            to: home,
        };

        let labels = walked_labels(&search, Some("no-checkout-has-this"), None);

        assert_eq!(labels.len(), 3, "{labels:?}");
        assert!(!labels.iter().any(|l| l.contains("outside")), "{labels:?}");
    }

    #[test]
    fn test_locate_stops_at_the_first_unambiguous_single_checkout() {
        let (_tmp, home, search) = layout(0);
        dep_checkout(&home.join("ws/project/dep-near"), "main");

        let labels = walked_labels(&search, None, None);

        assert_eq!(labels, ["ws/project/dep-near"]);
    }
}
