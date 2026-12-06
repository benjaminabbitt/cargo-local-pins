//! The consumer: the project whose dependencies are being patched or
//! repinned, as seen from one worktree of it: its branch, the remote keys it
//! is known by, and what the home config says about it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::config::{self, Label};
use crate::error::Error;
use crate::gitremote::canonical;
use crate::scan::{branch_of, remotes};

#[derive(Debug, Clone)]
pub struct Consumer {
    /// The workspace root of this worktree.
    pub root: PathBuf,
    /// The branch checked out here; `None` when HEAD is detached.
    pub branch: Option<String>,
    /// The canonical key of each remote of the consumer, in config order.
    pub remote_keys: Vec<String>,
    /// The `[local]` key the config has an entry for, if it has one.
    pub project_key: Option<String>,
    /// The config file read.
    pub config_path: PathBuf,
    /// The labels the config gives: this project's entry over `"*"`.
    pub labels: BTreeMap<String, Label>,
    /// The config's explicit search roots, resolved; `None` when it sets none.
    pub search_roots: Option<Vec<PathBuf>>,
}

impl Consumer {
    /// The consumer rooted at `root`, with the home config read.
    pub fn read(root: &Path) -> Result<Consumer, Error> {
        let (config_path, config) = crate::cli::home_config()?;
        let remote_keys: Vec<String> = remotes(root).iter().filter_map(|r| canonical(r)).collect();
        let labels = config
            .effective(&remote_keys)
            .map_err(|e| Error::BadConfig {
                detail: e.to_string(),
            })?;
        Ok(Consumer {
            root: root.to_path_buf(),
            branch: branch_of(root),
            project_key: config.project_key(&remote_keys),
            search_roots: config.search_paths(&config::real_home()),
            remote_keys,
            config_path,
            labels,
        })
    }

    /// The key `config add` writes this project's entry under: the first
    /// remote's canonical key.
    pub fn own_key(&self) -> Result<&str, Error> {
        self.remote_keys
            .first()
            .map(String::as_str)
            .ok_or_else(|| Error::NoRemote {
                root: self.root.display().to_string(),
            })
    }
}
