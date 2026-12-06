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
/// names a rev for, and the pins moved. Every dependency table is read:
/// `[dependencies]`, `[dev-dependencies]`, `[build-dependencies]`, each
/// `[target.*]` one, and `[workspace.dependencies]`, in inline or table
/// form. A git dependency with no `rev` (a branch or tag) is left alone, as
/// is one already at the new rev. Everything else in the text, comments and
/// spacing included, is kept.
pub fn rewrite_revs(
    manifest: &str,
    newrev: impl Fn(&str) -> Option<String>,
) -> Result<(String, Vec<Change>), toml_edit::TomlError> {
    let _ = newrev;
    Ok((manifest.to_string(), Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "1111111111111111111111111111111111111111";
    const NEW: &str = "2222222222222222222222222222222222222222";
    const URL: &str = "https://github.com/o/lib";

    fn to_new(url: &str) -> Option<String> {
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
}
