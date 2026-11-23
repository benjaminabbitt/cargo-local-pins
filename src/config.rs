//! The user's local-pins config: where to look for checkouts.
//!
//! File: `$XDG_CONFIG_HOME/local-pins/config.toml`, else
//! `<home>/.config/local-pins/config.toml`.
//!
//! ```toml
//! search_paths = ["~/workspace", "/opt/src"]
//! ```
//!
//! `~` and relative paths resolve against the user's home. With no file, or
//! no `search_paths`, the search path is the home directory alone.
//!
//! "Home" is the account's home from the password database, not `$HOME`:
//! agent harnesses commonly remap `$HOME` to a sandbox directory.

use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::errmsg;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub search_paths: Vec<PathBuf>,
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("{msg}: {0}", msg = errmsg::BAD_CONFIG)]
    Parse(String),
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

/// Parse the config file's text (`None` when there is no file).
pub fn parse(text: Option<&str>, home: &Path) -> Result<Config, ConfigError> {
    let default = || Config {
        search_paths: vec![home.to_path_buf()],
    };
    let Some(text) = text else {
        return Ok(default());
    };
    let doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| ConfigError::Parse(e.to_string()))?;
    let Some(item) = doc.get("search_paths") else {
        return Ok(default());
    };
    let array = item
        .as_array()
        .ok_or_else(|| ConfigError::Parse("search_paths must be an array of strings".into()))?;
    let search_paths = array
        .iter()
        .map(|v| {
            v.as_str().map(|s| resolve(s, home)).ok_or_else(|| {
                ConfigError::Parse("search_paths must be an array of strings".into())
            })
        })
        .collect::<Result<_, _>>()?;
    Ok(Config { search_paths })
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

    #[test]
    fn test_parse_no_file_defaults_to_home() {
        assert_eq!(parse(None, &home()).unwrap().search_paths, vec![home()]);
    }

    #[test]
    fn test_parse_without_search_paths_defaults_to_home() {
        assert_eq!(
            parse(Some("# nothing\n"), &home()).unwrap().search_paths,
            vec![home()]
        );
    }

    #[test]
    fn test_parse_resolves_tilde_relative_and_absolute_paths() {
        let text = "search_paths = [\"~/workspace\", \"~\", \"src\", \"/opt/src\"]\n";

        assert_eq!(
            parse(Some(text), &home()).unwrap().search_paths,
            vec![
                PathBuf::from("/home/u/workspace"),
                PathBuf::from("/home/u"),
                PathBuf::from("/home/u/src"),
                PathBuf::from("/opt/src"),
            ]
        );
    }

    #[test]
    fn test_parse_tilde_user_is_not_expanded() {
        assert_eq!(
            parse(Some("search_paths = [\"~bob/w\"]\n"), &home())
                .unwrap()
                .search_paths,
            vec![PathBuf::from("/home/u/~bob/w")]
        );
    }

    #[test]
    fn test_parse_empty_search_paths_means_none() {
        assert!(
            parse(Some("search_paths = []\n"), &home())
                .unwrap()
                .search_paths
                .is_empty()
        );
    }

    #[test]
    fn test_parse_rejects_bad_toml_and_wrong_types() {
        assert!(parse(Some("search_paths = [\n"), &home()).is_err());
        assert!(parse(Some("search_paths = \"~/w\"\n"), &home()).is_err());
        assert!(parse(Some("search_paths = [1]\n"), &home()).is_err());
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
