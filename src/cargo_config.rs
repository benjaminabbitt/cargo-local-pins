//! Keep an optional `include` of the patch file in `.cargo/config.toml`.
//!
//! The include is `{ path = "local-pins.toml", optional = true }`, so the
//! committed config works unchanged on a machine with no patch file. It is
//! appended last: Cargo gives later includes precedence over earlier ones.

use thiserror::Error;
use toml_edit::{Array, DocumentMut, InlineTable, Value};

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
    let mut doc: DocumentMut = existing
        .unwrap_or_default()
        .parse()
        .map_err(|e: toml_edit::TomlError| CargoConfigError::Parse(e.to_string()))?;
    let mut ours = InlineTable::new();
    ours.insert("path", PATCH_FILE.into());
    ours.insert("optional", true.into());
    ours.fmt();

    let mut includes = match doc.get("include") {
        None => Array::new(),
        Some(item) => match item.as_value() {
            Some(Value::String(s)) if s.value() == PATCH_FILE => return Ok(None),
            Some(Value::String(s)) => Array::from_iter([s.value().as_str()]),
            Some(Value::Array(a)) if a.iter().any(names_patch_file) => return Ok(None),
            Some(Value::Array(a)) => a.clone(),
            _ => {
                return Err(CargoConfigError::Parse(
                    "include must be a string or an array".into(),
                ));
            }
        },
    };
    includes.push(ours);
    includes.fmt();
    doc.insert("include", toml_edit::value(includes));
    Ok(Some(doc.to_string()))
}

/// The config text with every include of [`PATCH_FILE`] taken out (and the
/// `include` key with them when nothing else is left in it), or `None` when
/// `existing` holds none. Comments and formatting are otherwise preserved.
pub fn remove_include(existing: &str) -> Result<Option<String>, CargoConfigError> {
    let mut doc: DocumentMut = existing
        .parse()
        .map_err(|e: toml_edit::TomlError| CargoConfigError::Parse(e.to_string()))?;
    let Some(item) = doc.get_mut("include") else {
        return Ok(None);
    };
    let drop_key = match item.as_value_mut() {
        Some(Value::String(s)) => {
            if s.value() != PATCH_FILE {
                return Ok(None);
            }
            true
        }
        Some(Value::Array(a)) => {
            if !a.iter().any(names_patch_file) {
                return Ok(None);
            }
            a.retain(|v| !names_patch_file(v));
            a.fmt();
            a.is_empty()
        }
        _ => return Ok(None),
    };
    if drop_key {
        doc.remove("include");
    }
    Ok(Some(doc.to_string()))
}

fn names_patch_file(v: &Value) -> bool {
    match v {
        Value::String(s) => s.value() == PATCH_FILE,
        Value::InlineTable(t) => t.get("path").and_then(Value::as_str) == Some(PATCH_FILE),
        _ => false,
    }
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
    fn test_remove_include_drops_the_key_when_it_held_only_ours() {
        let added = ensure_include(Some("[build]\njobs = 2\n"))
            .unwrap()
            .unwrap();

        let out = remove_include(&added).unwrap().unwrap();

        assert!(!out.contains("include"), "{out}");
        assert!(out.contains("jobs = 2"), "{out}");
    }

    #[test]
    fn test_remove_include_keeps_the_others_in_an_array() {
        let added = ensure_include(Some("include = [\"a.toml\"]\n"))
            .unwrap()
            .unwrap();

        let out = remove_include(&added).unwrap().unwrap();

        assert_eq!(includes(&out), vec!["a.toml"]);
    }

    #[test]
    fn test_remove_include_drops_a_string_include_of_ours() {
        let out = remove_include("include = \"local-pins.toml\"\n")
            .unwrap()
            .unwrap();

        assert_eq!(out.trim(), "");
    }

    #[test]
    fn test_remove_include_without_ours_is_none() {
        for existing in ["", "include = \"a.toml\"\n", "include = [\"a.toml\"]\n"] {
            assert_eq!(remove_include(existing).unwrap(), None, "{existing}");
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
