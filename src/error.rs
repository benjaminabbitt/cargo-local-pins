//! local-pins' errors: localizable diagnostics with an exit class, and the
//! catalog that renders them.

use std::fmt;

use diagnostic::{Arg, Diagnostic, code};
use exit_code::{Exit, ExitClass};
use presentation::Source;

/// This crate's en-US messages, under its package name (`diagnostic::build`).
pub const EN_US: Source = (
    env!("CARGO_PKG_NAME"),
    include_str!(concat!(env!("OUT_DIR"), "/en-US.ftl")),
);

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Error {
    NotACargoProject {
        detail: String,
    },
    CargoMetadataFailed {
        detail: String,
    },
    BadMetadata {
        detail: String,
    },
    BadConfig {
        detail: String,
    },
    BadCargoConfig {
        detail: String,
    },
    /// Several checkouts and nothing chose: one `\n  ...` line per repository.
    AmbiguousCheckout {
        choices: String,
    },
    /// A `--pick` matched no checkout; `choices` lists what it could have.
    UnknownPick {
        pick: String,
        choices: String,
    },
    UnknownSelection {
        name: String,
    },
    PatchNotUsed {
        detail: String,
    },
    /// A Cargo.lock to be committed or pushed resolves git dependencies
    /// from a path; `detail` names the lock, where, and the packages.
    PatchedLock {
        detail: String,
    },
    Io {
        what: String,
        detail: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        diagnostic::display(self, f)
    }
}

impl std::error::Error for Error {}

impl Diagnostic for Error {
    fn code(&self) -> &str {
        match self {
            Error::NotACargoProject { .. } => code!("not-a-cargo-project"),
            Error::CargoMetadataFailed { .. } => code!("cargo-metadata-failed"),
            Error::BadMetadata { .. } => code!("bad-metadata"),
            Error::BadConfig { .. } => code!("bad-config"),
            Error::BadCargoConfig { .. } => code!("bad-cargo-config"),
            Error::AmbiguousCheckout { .. } => code!("ambiguous-checkout"),
            Error::UnknownPick { .. } => code!("unknown-pick"),
            Error::UnknownSelection { .. } => code!("unknown-selection"),
            Error::PatchNotUsed { .. } => code!("patch-not-used"),
            Error::PatchedLock { .. } => code!("patched-lock"),
            Error::Io { .. } => code!("io-failed"),
        }
    }

    fn args(&self) -> Vec<(&str, Arg)> {
        match self {
            Error::NotACargoProject { detail }
            | Error::CargoMetadataFailed { detail }
            | Error::BadMetadata { detail }
            | Error::BadConfig { detail }
            | Error::BadCargoConfig { detail }
            | Error::PatchNotUsed { detail } => vec![("ext_err_txt", detail.as_str().into())],
            Error::PatchedLock { detail } => vec![("locks", detail.as_str().into())],
            Error::AmbiguousCheckout { choices } => vec![("choices", choices.as_str().into())],
            Error::UnknownPick { pick, choices } => vec![
                ("pick", pick.as_str().into()),
                ("choices", choices.as_str().into()),
            ],
            Error::UnknownSelection { name } => vec![("name", name.as_str().into())],
            Error::Io { what, detail } => vec![
                ("what", what.as_str().into()),
                ("ext_err_txt", detail.as_str().into()),
            ],
        }
    }
}

impl ExitClass for Error {
    /// What the request or the project's state forbids is refused; what was
    /// tried and broke failed.
    fn exit(&self) -> Exit {
        match self {
            Error::NotACargoProject { .. }
            | Error::BadConfig { .. }
            | Error::BadCargoConfig { .. }
            | Error::AmbiguousCheckout { .. }
            | Error::UnknownPick { .. }
            | Error::UnknownSelection { .. }
            | Error::PatchedLock { .. } => Exit::REFUSED,
            Error::CargoMetadataFailed { .. }
            | Error::BadMetadata { .. }
            | Error::PatchNotUsed { .. }
            | Error::Io { .. } => Exit::FAILED,
        }
    }
}

/// An I/O step that broke.
pub fn io(what: &str, e: impl fmt::Display) -> Error {
    Error::Io {
        what: what.to_string(),
        detail: e.to_string(),
    }
}

/// One value of every error, for the catalog test.
#[cfg(test)]
pub fn diagnostic_samples() -> Vec<Error> {
    let d = || "x".to_string();
    vec![
        Error::NotACargoProject { detail: d() },
        Error::CargoMetadataFailed { detail: d() },
        Error::BadMetadata { detail: d() },
        Error::BadConfig { detail: d() },
        Error::BadCargoConfig { detail: d() },
        Error::AmbiguousCheckout { choices: d() },
        Error::UnknownPick {
            pick: d(),
            choices: d(),
        },
        Error::UnknownSelection { name: d() },
        Error::PatchNotUsed { detail: d() },
        Error::PatchedLock { detail: d() },
        Error::Io {
            what: d(),
            detail: d(),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errmsg;

    fn catalog() -> presentation::Catalog {
        presentation::Catalog::en_us(&[EN_US]).expect("the catalog loads")
    }

    #[test]
    fn test_every_error_renders_from_the_catalog() {
        let catalog = catalog();
        for e in diagnostic_samples() {
            let message = catalog
                .render(&e)
                .unwrap_or_else(|u| panic!("{}: {u}", e.code()));
            assert!(!message.is_empty(), "{}", e.code());
            assert!(e.code().starts_with("local-pins-"), "{}", e.code());
        }
    }

    #[test]
    fn test_messages_hold_their_errmsg_text() {
        let catalog = catalog();
        let pairs = [
            (
                Error::NotACargoProject { detail: "d".into() },
                errmsg::NOT_A_CARGO_PROJECT,
            ),
            (
                Error::CargoMetadataFailed { detail: "d".into() },
                errmsg::CARGO_METADATA_FAILED,
            ),
            (
                Error::BadMetadata { detail: "d".into() },
                errmsg::BAD_METADATA,
            ),
            (Error::BadConfig { detail: "d".into() }, errmsg::BAD_CONFIG),
            (
                Error::BadCargoConfig { detail: "d".into() },
                errmsg::BAD_CARGO_CONFIG,
            ),
            (
                Error::AmbiguousCheckout {
                    choices: "\n  c".into(),
                },
                errmsg::AMBIGUOUS_CHECKOUT,
            ),
            (
                Error::UnknownPick {
                    pick: "p".into(),
                    choices: "".into(),
                },
                errmsg::UNKNOWN_PICK,
            ),
            (
                Error::UnknownSelection { name: "n".into() },
                errmsg::UNKNOWN_SELECTION,
            ),
            (
                Error::PatchNotUsed { detail: "d".into() },
                errmsg::PATCH_NOT_USED,
            ),
            (
                Error::PatchedLock { detail: "d".into() },
                errmsg::PATCHED_LOCK,
            ),
        ];
        for (e, text) in pairs {
            assert!(
                catalog.message(&e).contains(text),
                "{}: {}",
                e.code(),
                catalog.message(&e)
            );
        }
    }

    #[test]
    fn test_messages_carry_their_args() {
        let catalog = catalog();
        let e = Error::UnknownPick {
            pick: "nope".into(),
            choices: " (dev/a)".into(),
        };

        assert_eq!(
            catalog.message(&e),
            "--pick names no matching checkout: nope (dev/a)"
        );
    }

    #[test]
    fn test_choices_refusals_are_refused_and_breakage_failed() {
        assert_eq!(
            Error::AmbiguousCheckout { choices: "".into() }.exit(),
            Exit::REFUSED
        );
        assert_eq!(
            Error::UnknownSelection { name: "".into() }.exit(),
            Exit::REFUSED
        );
        assert_eq!(
            Error::NotACargoProject { detail: "".into() }.exit(),
            Exit::REFUSED
        );
        assert_eq!(
            Error::PatchNotUsed { detail: "".into() }.exit(),
            Exit::FAILED
        );
        assert_eq!(io("write", "x").exit(), Exit::FAILED);
    }

    #[test]
    fn test_display_is_the_code_and_args() {
        let e = Error::UnknownSelection {
            name: "gamma".into(),
        };

        assert!(
            e.to_string().starts_with("local-pins-unknown-selection"),
            "{e}"
        );
        assert!(e.to_string().contains("gamma"), "{e}");
    }
}
