//! Canonical form of a git remote URL, so different spellings of one
//! repository compare equal.
//!
//! The key is `host[:port]/path`: scheme, userinfo, `git+` prefix, query,
//! fragment, a trailing `/` and a trailing `.git` are dropped; the host is
//! lowercased; on github.com the whole key is lowercased, as GitHub paths are
//! case-insensitive. scp-like `user@host:path` is read as ssh. `file://` URLs
//! key as `file/<absolute path>`.

/// The canonical key of `url`, or `None` when it is not a git URL we can read.
pub fn canonical(url: &str) -> Option<String> {
    let url = url.trim();
    let url = url.strip_prefix("git+").unwrap_or(url);
    let (host, port, path) = if let Some((scheme, rest)) = url.split_once("://") {
        let scheme = scheme.to_ascii_lowercase();
        let rest = rest.split(['?', '#']).next().unwrap_or_default();
        if scheme == "file" {
            let path = trim_path(rest)?;
            return path.starts_with('/').then(|| format!("file{path}"));
        }
        let default_port = match scheme.as_str() {
            "https" => "443",
            "http" => "80",
            "ssh" => "22",
            "git" => "9418",
            _ => return None,
        };
        let (authority, path) = rest.split_once('/')?;
        let hostport = authority.rsplit('@').next().unwrap_or_default();
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (hostport, None),
        };
        (
            host,
            port.filter(|p| !p.is_empty() && *p != default_port),
            path,
        )
    } else {
        // scp-like: [user@]host:path
        let (left, path) = url.split_once(':')?;
        if left.contains('/') || path.starts_with("//") {
            return None;
        }
        (left.rsplit('@').next().unwrap_or_default(), None, path)
    };
    if host.is_empty() || host.contains(char::is_whitespace) {
        return None;
    }
    let path = trim_path(path)?;
    let path = path.trim_start_matches('/');
    let host = host.to_ascii_lowercase();
    let key = match port {
        Some(port) => format!("{host}:{port}/{path}"),
        None => format!("{host}/{path}"),
    };
    Some(if host == "github.com" {
        key.to_lowercase()
    } else {
        key
    })
}

/// `path` without trailing `/` and `.git`; `None` when nothing usable is left.
fn trim_path(path: &str) -> Option<&str> {
    let path = path.trim_end_matches('/');
    let path = path
        .strip_suffix(".git")
        .unwrap_or(path)
        .trim_end_matches('/');
    let usable = !path.trim_start_matches('/').is_empty() && !path.contains(char::is_whitespace);
    usable.then_some(path)
}

/// A repository's short name: the last path segment of its URL, without
/// `.git`, as written (`https://github.com/o/rust-support.git` is
/// `rust-support`). `None` when `url` has no path.
pub fn repo_name(url: &str) -> Option<String> {
    canonical(url)?;
    let url = url.trim();
    let url = url.strip_prefix("git+").unwrap_or(url);
    let url = url.split(['?', '#']).next().unwrap_or_default();
    let path = trim_path(url)?;
    path.rsplit(['/', ':']).next().map(str::to_string)
}

/// Whether `name` names the repository at `url` (case-insensitively).
pub fn names_repo(url: &str, name: &str) -> bool {
    repo_name(url).is_some_and(|r| r.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::{canonical, names_repo, repo_name};

    fn key(url: &str) -> String {
        canonical(url).unwrap_or_else(|| panic!("no key for {url}"))
    }

    #[test]
    fn test_canonical_https_url_drops_scheme() {
        assert_eq!(key("https://github.com/o/r"), "github.com/o/r");
    }

    #[test]
    fn test_canonical_spellings_of_one_repo_are_equal() {
        let want = "github.com/o/r";
        for url in [
            "https://github.com/o/r",
            "https://github.com/o/r.git",
            "https://github.com/o/r/",
            "https://github.com/o/r.git/",
            "git+https://github.com/o/r?rev=abc123#abc123",
            "ssh://git@github.com/o/r.git",
            "git@github.com:o/r.git",
            "https://user@github.com/o/r",
            "http://github.com/o/r",
        ] {
            assert_eq!(key(url), want, "{url}");
        }
    }

    #[test]
    fn test_canonical_github_is_case_insensitive() {
        assert_eq!(
            key("https://GitHub.com/Owner/Repo"),
            "github.com/owner/repo"
        );
    }

    #[test]
    fn test_canonical_other_hosts_keep_path_case() {
        assert_eq!(
            key("https://Git.Example.com/Owner/Repo.git"),
            "git.example.com/Owner/Repo"
        );
    }

    #[test]
    fn test_canonical_keeps_nondefault_port_and_drops_ssh_default() {
        assert_eq!(
            key("ssh://git@host.example:2222/o/r"),
            "host.example:2222/o/r"
        );
        assert_eq!(key("ssh://git@host.example:22/o/r"), "host.example/o/r");
    }

    #[test]
    fn test_canonical_git_protocol_and_empty_port() {
        assert_eq!(key("git://github.com/o/r.git"), "github.com/o/r");
        assert_eq!(key("git://host.example:9418/o/r"), "host.example/o/r");
        assert_eq!(key("ssh://git@host.example:/o/r"), "host.example/o/r");
    }

    #[test]
    fn test_canonical_file_url_keys_by_path() {
        assert_eq!(key("file:///srv/git/r.git"), "file/srv/git/r");
    }

    #[test]
    fn test_canonical_different_repos_differ() {
        assert_ne!(
            key("https://github.com/o/r"),
            key("https://github.com/o/r2")
        );
        assert_ne!(key("https://github.com/o/r"), key("https://gitlab.com/o/r"));
    }

    #[test]
    fn test_repo_name_is_last_segment_without_dot_git() {
        for url in [
            "https://github.com/o/rust-support",
            "https://github.com/o/rust-support.git",
            "https://github.com/o/rust-support/",
            "git+https://github.com/o/rust-support?rev=abc#abc",
            "git@github.com:o/rust-support.git",
            "file:///srv/git/rust-support",
        ] {
            assert_eq!(repo_name(url).as_deref(), Some("rust-support"), "{url}");
        }
        assert_eq!(repo_name("https://github.com/"), None);
    }

    #[test]
    fn test_names_repo_ignores_case() {
        assert!(names_repo(
            "https://github.com/o/Rust-Support",
            "rust-support"
        ));
        assert!(!names_repo("https://github.com/o/rust-support", "rust"));
    }

    #[test]
    fn test_canonical_rejects_non_urls() {
        assert_eq!(canonical(""), None);
        assert_eq!(canonical("not a url"), None);
        assert_eq!(canonical("https://github.com/"), None);
        assert_eq!(canonical("https://github.com"), None);
        assert_eq!(canonical("git@:o/r"), None);
        assert_eq!(canonical("dir/sub:o/r"), None);
        assert_eq!(canonical("host://o/r"), None);
        assert_eq!(canonical("file://relative/r"), None);
        assert_eq!(
            canonical("registry+https://github.com/rust-lang/crates.io-index"),
            None
        );
    }
}
