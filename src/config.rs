//! The user's local-pins config: where to look for checkouts, and which
//! dependencies are developed locally.
//!
//! File: `$XDG_CONFIG_HOME/local-pins/config.toml`, else
//! `<home>/.config/local-pins/config.toml`; a tidemark document (the stamp is
//! `schema_version`), read and written losslessly through `tidemark-toml`, so
//! it stays hand- and agent-editable: comments and order survive an edit.
//!
//! ```toml
//! schema_version = 1
//! search_paths = ["~/workspace", "/opt/src"]
//!
//! # Per consumer project, keyed by its canonical remote; "*" is every project.
//! # A dependency (its repository's name, or a crate) = the checkout label to use.
//! [local."github.com/benjaminabbitt/ctxloom"]
//! rust-support = "main"
//! [local."*"]
//! harp = "main"
//! ```
//!
//! The file before versions (no stamp, `search_paths` only) is version 0; a
//! step lifts it. `~` and relative paths resolve against the user's home.
//! With no file, or no `search_paths`, the search path is the home directory
//! alone.
//!
//! The per-project entry over `"*"` is a layering, read through `ply`: each
//! is a layer, so every label knows which one it came from.
//!
//! "Home" is the account's home from the password database, not `$HOME`:
//! agent harnesses commonly remap `$HOME` to a sandbox directory.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use file_system::Fs;
use ply::{Graph, Path as PlyPath, Sourced};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tidemark::{Registry, UNSTAMPED};
use tidemark_files::{Layout, Opened, Value};
use tidemark_toml::Toml;

use crate::errmsg;

/// The schema version this tool writes.
pub const SCHEMA_VERSION: u32 = 1;
/// Where the stamp is: a root key.
const STAMP_KEY: &str = "schema_version";
/// The `[local]` entry every project shares.
pub const EVERY_PROJECT: &str = "*";
/// The layer names `ply` reports.
const EVERY_PROJECT_LAYER: &str = "every-project";
const PROJECT_LAYER: &str = "project";

/// The config before versions: no stamp, the search path alone.
#[derive(Clone, PartialEq, Debug, Default, Deserialize, Serialize)]
struct Unstamped {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    search_paths: Option<Vec<String>>,
}

/// The config at the current version.
#[derive(Clone, PartialEq, Debug, Default, Deserialize, Serialize)]
pub struct HomeConfig {
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_paths: Option<Vec<String>>,
    /// Consumer remote key (or `"*"`) to dependency to checkout label.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub local: BTreeMap<String, BTreeMap<String, String>>,
}

/// Version 0 to 1: the stamp, and nothing else.
impl From<Unstamped> for HomeConfig {
    fn from(old: Unstamped) -> HomeConfig {
        HomeConfig {
            schema_version: SCHEMA_VERSION,
            search_paths: old.search_paths,
            local: BTreeMap::new(),
        }
    }
}

/// Which entry of `[local]` a label came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Entry {
    /// The consumer's own entry, keyed by its remote.
    Project,
    /// The `"*"` entry.
    EveryProject,
}

/// The checkout label the config gives a dependency, and where it came from.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Label {
    pub label: String,
    pub from: Entry,
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("{msg}: {0}", msg = errmsg::BAD_CONFIG)]
    Parse(String),
}

fn bad(e: impl std::fmt::Display) -> ConfigError {
    ConfigError::Parse(e.to_string())
}

/// The current user's home directory from the password database.
pub fn real_home() -> PathBuf {
    nix::unistd::User::from_uid(nix::unistd::getuid())
        .ok()
        .flatten()
        .map(|u| u.dir)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Where the config file lives.
pub fn config_path(home: &Path, xdg_config_home: Option<&Path>) -> PathBuf {
    xdg_config_home
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home.join(".config"))
        .join("local-pins/config.toml")
}

/// The file's versions: 0 (no stamp) lifted to the current.
fn registry() -> Registry<HomeConfig> {
    Registry::builder(UNSTAMPED, SCHEMA_VERSION)
        .forward::<Unstamped, HomeConfig>(UNSTAMPED)
        .build()
        .expect("the one step lines up with the versions")
}

fn layout() -> Layout<Toml> {
    Layout::new(Toml)
        .root_key(STAMP_KEY)
        .at::<Unstamped>(UNSTAMPED)
        .at::<HomeConfig>(SCHEMA_VERSION)
}

/// Parse the file's text, migrated in memory to the current version.
pub fn parse(text: &str) -> Result<Opened<HomeConfig>, ConfigError> {
    layout()
        .read(&mut text.as_bytes(), &registry())
        .map_err(bad)
}

/// The config at `path`, migrated in memory and never written; `None` when
/// there is no file.
pub fn load(fs: &dyn Fs, path: &Path) -> Result<Option<Opened<HomeConfig>>, ConfigError> {
    match fs.metadata(path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(bad(e)),
    }
    tidemark_files::load(fs, path, &layout(), &registry())
        .map(Some)
        .map_err(bad)
}

/// A directory made as `create_dir_all` makes one (0777 before the umask).
const DIR_MODE: os::Mode = os::Mode::from_bits(0o777);

/// Record `dep = label` under `[local.<key>]` (see [`edit`]).
pub fn add(fs: &dyn Fs, path: &Path, key: &str, dep: &str, label: &str) -> Result<(), ConfigError> {
    edit(fs, path, |config| {
        config
            .local
            .entry(key.to_string())
            .or_default()
            .insert(dep.to_string(), label.to_string());
    })
}

/// Add `dir` to `search_paths` (see [`edit`]); a directory already there is
/// left as it is.
pub fn add_search_path(fs: &dyn Fs, path: &Path, dir: &str) -> Result<(), ConfigError> {
    edit(fs, path, |config| {
        let paths = config.search_paths.get_or_insert_with(Vec::new);
        if !paths.iter().any(|p| p == dir) {
            paths.push(dir.to_string());
        }
    })
}

/// Change the config with `change`, creating the file stamped when it is not
/// there and editing it in place when it is: what the change does not touch
/// keeps its bytes (comments, order), and a file carried up a version is
/// first copied to `<file>.pre-<version>`.
pub fn edit(
    fs: &dyn Fs,
    path: &Path,
    change: impl FnOnce(&mut HomeConfig),
) -> Result<(), ConfigError> {
    match load(fs, path)? {
        Some(mut opened) => {
            change(&mut opened.object);
            opened.object.schema_version = SCHEMA_VERSION;
            tidemark_files::save(fs, path, &layout(), &opened, &registry())
                .map(drop)
                .map_err(bad)
        }
        None => {
            if let Some(dir) = path.parent() {
                fs.create_dir_all(dir, DIR_MODE).map_err(bad)?;
            }
            let mut config = HomeConfig::default();
            change(&mut config);
            config.schema_version = SCHEMA_VERSION;
            tidemark_files::create(fs, path, &layout(), &config, &registry())
                .map(drop)
                .map_err(bad)
        }
    }
}

impl HomeConfig {
    /// The explicit search roots, resolved against `home`; `None` when the
    /// file sets none (the search then walks up from the working directory).
    pub fn search_paths(&self, home: &Path) -> Option<Vec<PathBuf>> {
        self.search_paths
            .as_ref()
            .map(|paths| paths.iter().map(|p| resolve(p, home)).collect())
    }

    /// The labels for a consumer whose remote keys are `remotes`: its own
    /// entry laid over `"*"`, per dependency, by `ply`'s layering (a layer
    /// each, the project's on top), so every label knows its entry.
    pub fn effective(&self, remotes: &[String]) -> Result<BTreeMap<String, Label>, ConfigError> {
        let local = tidemark_files::to_value(&self.local).map_err(bad)?;
        let entry = |key: &str| match &local {
            Value::Map(entries) => entries
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone()),
            _ => None,
        };
        let mut graph = Graph::builder();
        if let Some(every) = entry(EVERY_PROJECT) {
            graph = graph.layer(EVERY_PROJECT_LAYER, every);
        }
        if let Some(own) = self
            .project_key(remotes)
            .filter(|k| k != EVERY_PROJECT)
            .and_then(|k| entry(&k))
        {
            graph = graph.layer(PROJECT_LAYER, own);
        }
        let graph = graph.build().map_err(bad)?;
        let Some(root) = graph.get(&PlyPath::root()) else {
            return Ok(BTreeMap::new());
        };
        let sourced: BTreeMap<String, Sourced<String>> = root.decode().map_err(bad)?;
        Ok(sourced
            .into_iter()
            .map(|(dep, label)| {
                let from = match graph.layer_name(label.origin()) {
                    PROJECT_LAYER => Entry::Project,
                    _ => Entry::EveryProject,
                };
                (
                    dep,
                    Label {
                        label: label.into_inner(),
                        from,
                    },
                )
            })
            .collect())
    }

    /// The consumer's own `[local]` key: the first of `remotes` the file has
    /// an entry for.
    pub fn project_key(&self, remotes: &[String]) -> Option<String> {
        remotes
            .iter()
            .find(|r| self.local.contains_key(r.as_str()))
            .cloned()
    }
}

/// `~`, `~/x` and relative paths against `home`; absolute paths as given.
pub fn resolve(path: &str, home: &Path) -> PathBuf {
    match path.strip_prefix('~') {
        Some("") => home.to_path_buf(),
        Some(rest) if rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => home.join(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn home() -> PathBuf {
        PathBuf::from("/home/u")
    }

    fn cfg(text: &str) -> HomeConfig {
        parse(text).unwrap().object
    }

    fn host_fs() -> file_system::Os {
        file_system::Os::new(os::host(), Path::new("/")).unwrap()
    }

    #[test]
    fn test_no_search_paths_means_no_explicit_root() {
        assert_eq!(cfg("# nothing\n").search_paths(&home()), None);
    }

    #[test]
    fn test_search_paths_resolve_tilde_relative_and_absolute() {
        let c = cfg("search_paths = [\"~/workspace\", \"~\", \"src\", \"/opt/src\"]\n");

        assert_eq!(
            c.search_paths(&home()),
            Some(vec![
                PathBuf::from("/home/u/workspace"),
                PathBuf::from("/home/u"),
                PathBuf::from("/home/u/src"),
                PathBuf::from("/opt/src"),
            ])
        );
    }

    #[test]
    fn test_tilde_user_is_not_expanded() {
        assert_eq!(
            cfg("search_paths = [\"~bob/w\"]\n").search_paths(&home()),
            Some(vec![PathBuf::from("/home/u/~bob/w")])
        );
    }

    #[test]
    fn test_empty_search_paths_means_none() {
        assert_eq!(
            cfg("search_paths = []\n").search_paths(&home()),
            Some(vec![])
        );
    }

    #[test]
    fn test_parse_rejects_bad_toml_and_wrong_types() {
        assert!(parse("search_paths = [\n").is_err());
        assert!(parse("search_paths = \"~/w\"\n").is_err());
        assert!(parse("search_paths = [1]\n").is_err());
    }

    #[test]
    fn test_the_file_before_versions_is_upcast_to_the_current_one() {
        let opened = parse("search_paths = [\"~/workspace\"]\n").unwrap();

        assert!(opened.migrated());
        assert_eq!(opened.from(), UNSTAMPED);
        assert_eq!(opened.object.schema_version, SCHEMA_VERSION);
        assert_eq!(
            opened.object.search_paths,
            Some(vec!["~/workspace".to_string()])
        );
        assert!(opened.object.local.is_empty());
    }

    #[test]
    fn test_a_stamped_file_is_read_as_it_is() {
        let opened =
            parse("schema_version = 1\n[local.\"github.com/a/b\"]\nrust-support = \"main\"\n")
                .unwrap();

        assert!(!opened.migrated());
        assert_eq!(
            opened.object.local["github.com/a/b"]["rust-support"],
            "main"
        );
    }

    #[test]
    fn test_a_newer_version_is_refused() {
        assert!(parse("schema_version = 2\n").is_err());
    }

    fn two_entries() -> HomeConfig {
        cfg(concat!(
            "schema_version = 1\n",
            "[local.\"*\"]\nrust-support = \"main\"\nharp = \"harp/main\"\n",
            "[local.\"github.com/a/b\"]\nrust-support = \"feature\"\ntaskloom = \"tl\"\n",
        ))
    }

    #[test]
    fn test_the_project_entry_wins_per_key_over_every_project() {
        let labels = two_entries().effective(&["github.com/a/b".into()]).unwrap();

        assert_eq!(labels["rust-support"].label, "feature");
        assert_eq!(labels["rust-support"].from, Entry::Project);
        assert_eq!(labels["taskloom"].from, Entry::Project);
        assert_eq!(labels["harp"].label, "harp/main");
        assert_eq!(labels["harp"].from, Entry::EveryProject);
        assert_eq!(labels.len(), 3);
    }

    #[test]
    fn test_a_project_with_no_entry_gets_every_project_alone() {
        let labels = two_entries()
            .effective(&["github.com/other/x".into()])
            .unwrap();

        assert_eq!(labels["rust-support"].label, "main");
        assert_eq!(labels["rust-support"].from, Entry::EveryProject);
        assert_eq!(labels.len(), 2);
    }

    #[test]
    fn test_project_key_is_the_first_remote_the_file_has_an_entry_for() {
        let c = two_entries();

        assert_eq!(
            c.project_key(&["github.com/x/y".into(), "github.com/a/b".into()]),
            Some("github.com/a/b".to_string())
        );
        assert_eq!(c.project_key(&["github.com/x/y".into()]), None);
    }

    #[test]
    fn test_add_creates_a_stamped_file_and_its_directory() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("deep/local-pins/config.toml");

        add(&host_fs(), &path, "github.com/a/b", "rust-support", "main").unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        let read = parse(&text).unwrap();
        assert!(!read.migrated(), "{text}");
        assert_eq!(read.object.local["github.com/a/b"]["rust-support"], "main");
    }

    #[test]
    fn test_add_keeps_the_comments_and_order_of_a_hand_edited_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("config.toml");
        let hand = concat!(
            "# my local-pins config\n",
            "schema_version = 1\n",
            "search_paths = [\"~/workspace\"]  # where I clone\n",
            "\n",
            "# ctxloom and the family\n",
            "[local.\"github.com/a/b\"]\n",
            "rust-support = \"main\"  # always the trunk\n",
        );
        std::fs::write(&path, hand).unwrap();

        add(&host_fs(), &path, "github.com/a/b", "harp", "harp/main").unwrap();
        add(&host_fs(), &path, EVERY_PROJECT, "taskloom", "tl").unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        for kept in [
            "# my local-pins config\n",
            "search_paths = [\"~/workspace\"]  # where I clone\n",
            "# ctxloom and the family\n",
            "rust-support = \"main\"  # always the trunk\n",
        ] {
            assert!(text.contains(kept), "lost {kept:?} in:\n{text}");
        }
        assert!(
            text.find("# my local-pins config").unwrap() < text.find("search_paths").unwrap()
                && text.find("search_paths").unwrap() < text.find("rust-support").unwrap(),
            "{text}"
        );
        let c = parse(&text).unwrap().object;
        assert_eq!(c.local["github.com/a/b"]["harp"], "harp/main");
        assert_eq!(c.local["github.com/a/b"]["rust-support"], "main");
        assert_eq!(c.local[EVERY_PROJECT]["taskloom"], "tl");
    }

    #[test]
    fn test_add_to_the_file_before_versions_stamps_it_keeps_comments_and_backs_it_up() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("config.toml");
        let old = "# mine\nsearch_paths = [\"~/w\"]  # clones\n";
        std::fs::write(&path, old).unwrap();

        add(&host_fs(), &path, EVERY_PROJECT, "harp", "main").unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("# mine\n") && text.contains("# clones"),
            "{text}"
        );
        let read = parse(&text).unwrap();
        assert!(!read.migrated(), "{text}");
        assert_eq!(read.object.search_paths, Some(vec!["~/w".to_string()]));
        assert_eq!(read.object.local[EVERY_PROJECT]["harp"], "main");
        let backup = tmp.path().join("config.toml.pre-0");
        assert_eq!(std::fs::read_to_string(backup).unwrap(), old);
    }

    #[test]
    fn test_add_search_path_appends_once_keeping_comments() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("config.toml");
        std::fs::write(
            &path,
            "# mine\nschema_version = 1\nsearch_paths = [\"~/a\"]  # first\n",
        )
        .unwrap();

        add_search_path(&host_fs(), &path, "~/b").unwrap();
        add_search_path(&host_fs(), &path, "~/b").unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("# mine\n") && text.contains("# first"),
            "{text}"
        );
        assert_eq!(
            parse(&text).unwrap().object.search_paths,
            Some(vec!["~/a".to_string(), "~/b".to_string()])
        );
    }

    #[test]
    fn test_add_search_path_creates_the_stamped_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("c/config.toml");

        add_search_path(&host_fs(), &path, "~/workspace").unwrap();

        let read = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(!read.migrated());
        assert_eq!(
            read.object.search_paths,
            Some(vec!["~/workspace".to_string()])
        );
    }

    #[test]
    fn test_config_path_prefers_xdg_config_home() {
        assert_eq!(
            config_path(&home(), Some(Path::new("/x/cfg"))),
            PathBuf::from("/x/cfg/local-pins/config.toml")
        );
        assert_eq!(
            config_path(&home(), None),
            PathBuf::from("/home/u/.config/local-pins/config.toml")
        );
    }

    #[test]
    fn test_real_home_comes_from_passwd_not_home_env() {
        let uid = String::from_utf8(Command::new("id").arg("-u").output().unwrap().stdout).unwrap();
        let entry = Command::new("getent")
            .args(["passwd", uid.trim()])
            .output()
            .unwrap()
            .stdout;
        let passwd_home = String::from_utf8(entry)
            .unwrap()
            .trim()
            .split(':')
            .nth(5)
            .unwrap()
            .to_string();

        assert_eq!(real_home(), PathBuf::from(passwd_home));
    }
}
