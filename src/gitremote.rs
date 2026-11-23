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
    let _ = url;
    todo!()
}

#[cfg(test)]
mod tests {
    use super::canonical;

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
    fn test_canonical_rejects_non_urls() {
        assert_eq!(canonical(""), None);
        assert_eq!(canonical("not a url"), None);
        assert_eq!(
            canonical("registry+https://github.com/rust-lang/crates.io-index"),
            None
        );
    }
}
