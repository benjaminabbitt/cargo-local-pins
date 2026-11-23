//! Keep an optional `include` of the patch file in `.cargo/config.toml`.
//!
//! The include is `{ path = "local-pins.toml", optional = true }`, so the
//! committed config works unchanged on a machine with no patch file. It is
//! appended last: Cargo gives later includes precedence over earlier ones.

use thiserror::Error;

use crate::errmsg;

/// The patch file's name, relative to `.cargo/`.
pub const PATCH_FILE: &str = "local-pins.toml";

#[derive(Debug, Error)]
pub enum CargoConfigError {
    #[error("{msg}: {0}", msg = errmsg::BAD_CARGO_CONFIG)]
    Parse(String),
}

/// The config text with the include added, or `None` when `existing` already
/// includes [`PATCH_FILE`] (as a string or as a table's `path`). Comments and
/// formatting in `existing` are preserved. `existing` is `None` when the file
/// does not exist.
pub fn ensure_include(existing: Option<&str>) -> Result<Option<String>, CargoConfigError> {
    let _ = existing;
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn includes(text: &str) -> Vec<String> {
        let doc: toml_edit::DocumentMut = text.parse().unwrap();
        doc["include"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| match v.as_inline_table() {
                Some(t) => format!(
                    "{}{}",
                    t.get("path").unwrap().as_str().unwrap(),
                    if t.get("optional").and_then(|o| o.as_bool()) == Some(true) {
                        "?"
                    } else {
                        ""
                    }
                ),
                None => v.as_str().unwrap().to_string(),
            })
            .collect()
    }

    #[test]
    fn test_ensure_include_creates_config_when_missing() {
        let out = ensure_include(None).unwrap().unwrap();

        assert_eq!(
            out,
            "include = [{ path = \"local-pins.toml\", optional = true }]\n"
        );
    }

    #[test]
    fn test_ensure_include_adds_to_config_without_include_preserving_it() {
        let existing = "# keep me\n[build]\nrustflags = [\"-Dwarnings\"]\n";

        let out = ensure_include(Some(existing)).unwrap().unwrap();

        assert_eq!(includes(&out), vec!["local-pins.toml?"]);
        assert!(out.contains("# keep me\n"));
        assert!(out.contains("rustflags = [\"-Dwarnings\"]"));
        assert!(
            out.find("include").unwrap() < out.find("[build]").unwrap(),
            "include goes at the top:\n{out}"
        );
    }

    #[test]
    fn test_ensure_include_appends_after_a_string_include() {
        let out = ensure_include(Some("include = \"team.toml\"\n"))
            .unwrap()
            .unwrap();

        assert_eq!(includes(&out), vec!["team.toml", "local-pins.toml?"]);
    }

    #[test]
    fn test_ensure_include_appends_last_to_an_include_array() {
        let existing = "include = [\"a.toml\", { path = \"b.toml\", optional = true }]\n";

        let out = ensure_include(Some(existing)).unwrap().unwrap();

        assert_eq!(
            includes(&out),
            vec!["a.toml", "b.toml?", "local-pins.toml?"]
        );
    }

    #[test]
    fn test_ensure_include_is_idempotent() {
        let once = ensure_include(None).unwrap().unwrap();

        assert_eq!(ensure_include(Some(&once)).unwrap(), None);
    }

    #[test]
    fn test_ensure_include_accepts_existing_include_in_any_form() {
        for existing in [
            "include = \"local-pins.toml\"\n",
            "include = [\"local-pins.toml\"]\n",
            "include = [{ path = \"local-pins.toml\" }]\n",
        ] {
            assert_eq!(ensure_include(Some(existing)).unwrap(), None, "{existing}");
        }
    }

    #[test]
    fn test_ensure_include_invalid_toml_is_an_error() {
        assert!(matches!(
            ensure_include(Some("[build\n")),
            Err(CargoConfigError::Parse(_))
        ));
    }
}
