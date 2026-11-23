//! Keep the patch file out of git.

/// The `.gitignore` line, relative to the workspace root.
pub const ENTRY: &str = "/.cargo/local-pins.toml";

/// The `.gitignore` text with [`ENTRY`] appended, or `None` when a line
/// already names it (with or without the leading `/`, ignoring surrounding
/// whitespace). `existing` is `None` when there is no `.gitignore`. Appending
/// never joins onto an unterminated last line.
pub fn ensure_ignored(existing: Option<&str>) -> Option<String> {
    let text = existing.unwrap_or_default();
    let unrooted = ENTRY.trim_start_matches('/');
    if text
        .lines()
        .map(str::trim)
        .any(|l| l == ENTRY || l == unrooted)
    {
        return None;
    }
    let mut out = text.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(ENTRY);
    out.push('\n');
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ensure_ignored_creates_file_when_missing() {
        assert_eq!(
            ensure_ignored(None).as_deref(),
            Some("/.cargo/local-pins.toml\n")
        );
    }

    #[test]
    fn test_ensure_ignored_appends_to_existing() {
        assert_eq!(
            ensure_ignored(Some("/target\n")).as_deref(),
            Some("/target\n/.cargo/local-pins.toml\n")
        );
    }

    #[test]
    fn test_ensure_ignored_terminates_unterminated_last_line() {
        assert_eq!(
            ensure_ignored(Some("/target")).as_deref(),
            Some("/target\n/.cargo/local-pins.toml\n")
        );
    }

    #[test]
    fn test_ensure_ignored_already_present_is_none() {
        for existing in [
            "/.cargo/local-pins.toml\n",
            ".cargo/local-pins.toml\n",
            "/target\n  /.cargo/local-pins.toml  \n",
        ] {
            assert_eq!(ensure_ignored(Some(existing)), None, "{existing:?}");
        }
    }

    #[test]
    fn test_ensure_ignored_negation_or_comment_does_not_count() {
        assert!(ensure_ignored(Some("# /.cargo/local-pins.toml\n")).is_some());
        assert!(ensure_ignored(Some("!/.cargo/local-pins.toml\n")).is_some());
    }
}
