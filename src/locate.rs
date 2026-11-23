//! Find a named package inside a checkout: a git dependency's crate may sit
//! anywhere in its repository (often a workspace member), and the patch must
//! point at the crate's own directory.

use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use crate::scan::skipped;

/// The directory of the `Cargo.toml` whose `[package] name` is `name`,
/// searching `checkout` recursively but not `target`, hidden directories or
/// nested checkouts. `None` when no such package is there.
pub fn find_package(checkout: &Path, name: &str) -> Option<PathBuf> {
    WalkDir::new(checkout)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            e.depth() == 0
                || !(skipped(e) || (e.file_type().is_dir() && e.path().join(".git").exists()))
        })
        .flatten()
        .filter(|e| e.file_type().is_file() && e.file_name() == "Cargo.toml")
        .find(|e| package_name(e.path()).as_deref() == Some(name))
        .and_then(|e| e.path().parent().map(Path::to_path_buf))
}

fn package_name(manifest: &Path) -> Option<String> {
    let doc: toml_edit::DocumentMut = std::fs::read_to_string(manifest).ok()?.parse().ok()?;
    doc.get("package")?
        .get("name")?
        .as_str()
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::find_package;
    use std::fs;
    use tempfile::TempDir;

    fn manifest(dir: &std::path::Path, body: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("Cargo.toml"), body).unwrap();
    }

    fn package(dir: &std::path::Path, name: &str) {
        manifest(
            dir,
            &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
        );
    }

    #[test]
    fn test_find_package_at_checkout_root() {
        let tmp = TempDir::new().unwrap();
        package(tmp.path(), "foo");

        assert_eq!(
            find_package(tmp.path(), "foo"),
            Some(tmp.path().to_path_buf())
        );
    }

    #[test]
    fn test_find_package_in_workspace_member() {
        let tmp = TempDir::new().unwrap();
        manifest(tmp.path(), "[workspace]\nmembers = [\"crates/*\"]\n");
        package(&tmp.path().join("crates/foo-core"), "foo-core");
        package(&tmp.path().join("crates/foo"), "foo");

        assert_eq!(
            find_package(tmp.path(), "foo"),
            Some(tmp.path().join("crates/foo"))
        );
    }

    #[test]
    fn test_find_package_missing_is_none() {
        let tmp = TempDir::new().unwrap();
        package(tmp.path(), "foo");

        assert_eq!(find_package(tmp.path(), "bar"), None);
    }

    #[test]
    fn test_find_package_ignores_target_and_hidden_dirs() {
        let tmp = TempDir::new().unwrap();
        package(&tmp.path().join("target/package/foo-0.1.0"), "foo");
        package(&tmp.path().join(".hidden/foo"), "foo");

        assert_eq!(find_package(tmp.path(), "foo"), None);
    }

    #[test]
    fn test_find_package_does_not_enter_nested_checkouts() {
        let tmp = TempDir::new().unwrap();
        package(&tmp.path().join("vendor/other/foo"), "foo");
        fs::create_dir_all(tmp.path().join("vendor/other/.git")).unwrap();

        assert_eq!(find_package(tmp.path(), "foo"), None);
    }

    #[test]
    fn test_find_package_skips_unparseable_manifests() {
        let tmp = TempDir::new().unwrap();
        manifest(&tmp.path().join("broken"), "[package\n");
        package(&tmp.path().join("ok"), "foo");

        assert_eq!(find_package(tmp.path(), "foo"), Some(tmp.path().join("ok")));
    }
}
