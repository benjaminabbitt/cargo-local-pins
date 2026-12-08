//! local-pins' errors: localizable diagnostics with an exit class, and the
//! catalog that renders them.

use std::fmt;

use coded_diagnostic::{Arg, Diagnostic, code};
use exit_code::{Exit, ExitClass};
use presentation::Source;

/// This crate's en-US messages, under its package name (`coded_diagnostic::build`).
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
    /// `config add` for this project, which has no git remote to key the
    /// entry by.
    NoRemote {
        root: String,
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
    /// A Cargo.lock to be committed or pushed carries the patch (a git
    /// dependency resolved from a path, or an unused path patch); `detail`
    /// names each lock, where, the packages, and how to restore it.
    PatchedLock {
        detail: String,
    },
    /// A dependency checkout repin would pin to has uncommitted changes.
    DirtyCheckout {
        repo: String,
        path: String,
    },
    /// A dependency checkout repin would pin to has no branch checked out.
    DetachedCheckout {
        repo: String,
        path: String,
    },
    /// A dependency checkout repin would pin to and its remote's default
    /// branch each have commits the other lacks.
    DivergedCheckout {
        repo: String,
        path: String,
        upstream: String,
        tip: String,
    },
    /// `cargo update` could not move the lock to the new pins; nothing was
    /// changed.
    RepinLockFailed {
        detail: String,
    },
    /// Moving the pins would leave Cargo.lock holding a repository at more
    /// than one rev, because a dependency pins the other; nothing was
    /// changed. `splits` names each repository, its revs and who pins the
    /// old one.
    RepinWouldSplit {
        splits: String,
    },
    /// The checkout repin would pin to is an ancestor of the rev already
    /// pinned: it has not been fast-forwarded, and pinning it would move the
    /// pin backwards; nothing was changed.
    RepinBehindPin {
        repo: String,
        pin: String,
        head: String,
        path: String,
    },
    Io {
        what: String,
        detail: String,
    },
}

/// What repin says and goes on: a diagnostic with a code and a catalog
/// message, but no exit class.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Warning {
    /// A pinned dependency's HEAD is not on its remote: the project can
    /// build, and a push of it is refused until the dependency is pushed.
    UnpushedHead {
        repo: String,
        rev: String,
        detail: String,
    },
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        coded_diagnostic::display(self, f)
    }
}

impl Diagnostic for Warning {
    fn code(&self) -> &str {
        match self {
            Warning::UnpushedHead { .. } => code!("unpushed-head"),
        }
    }

    fn args(&self) -> Vec<(&str, Arg)> {
        match self {
            Warning::UnpushedHead { repo, rev, detail } => vec![
                ("repo", repo.as_str().into()),
                ("rev", rev.as_str().into()),
                ("detail", detail.as_str().into()),
            ],
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        coded_diagnostic::display(self, f)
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
            Error::NoRemote { .. } => code!("no-remote"),
            Error::AmbiguousCheckout { .. } => code!("ambiguous-checkout"),
            Error::UnknownPick { .. } => code!("unknown-pick"),
            Error::UnknownSelection { .. } => code!("unknown-selection"),
            Error::PatchNotUsed { .. } => code!("patch-not-used"),
            Error::PatchedLock { .. } => code!("patched-lock"),
            Error::DirtyCheckout { .. } => code!("dirty-checkout"),
            Error::DetachedCheckout { .. } => code!("detached-checkout"),
            Error::DivergedCheckout { .. } => code!("diverged-checkout"),
            Error::RepinLockFailed { .. } => code!("repin-lock-failed"),
            Error::RepinWouldSplit { .. } => code!("repin-would-split"),
            Error::RepinBehindPin { .. } => code!("repin-behind-pin"),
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
            | Error::RepinLockFailed { detail }
            | Error::PatchNotUsed { detail } => vec![("ext_err_txt", detail.as_str().into())],
            Error::DirtyCheckout { repo, path } | Error::DetachedCheckout { repo, path } => vec![
                ("repo", repo.as_str().into()),
                ("path", path.as_str().into()),
            ],
            Error::DivergedCheckout {
                repo,
                path,
                upstream,
                tip,
            } => vec![
                ("repo", repo.as_str().into()),
                ("path", path.as_str().into()),
                ("upstream", upstream.as_str().into()),
                ("tip", tip.as_str().into()),
            ],
            Error::RepinWouldSplit { splits } => vec![("splits", splits.as_str().into())],
            Error::RepinBehindPin {
                repo,
                pin,
                head,
                path,
            } => vec![
                ("repo", repo.as_str().into()),
                ("pin", pin.as_str().into()),
                ("head", head.as_str().into()),
                ("path", path.as_str().into()),
            ],
            Error::PatchedLock { detail } => vec![("locks", detail.as_str().into())],
            Error::AmbiguousCheckout { choices } => vec![("choices", choices.as_str().into())],
            Error::UnknownPick { pick, choices } => vec![
                ("pick", pick.as_str().into()),
                ("choices", choices.as_str().into()),
            ],
            Error::UnknownSelection { name } => vec![("name", name.as_str().into())],
            Error::NoRemote { root } => vec![("root", root.as_str().into())],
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
            | Error::NoRemote { .. }
            | Error::AmbiguousCheckout { .. }
            | Error::UnknownPick { .. }
            | Error::UnknownSelection { .. }
            | Error::PatchedLock { .. }
            | Error::DirtyCheckout { .. }
            | Error::DetachedCheckout { .. }
            | Error::RepinWouldSplit { .. }
            | Error::RepinBehindPin { .. }
            | Error::DivergedCheckout { .. } => Exit::REFUSED,
            Error::CargoMetadataFailed { .. }
            | Error::BadMetadata { .. }
            | Error::PatchNotUsed { .. }
            | Error::RepinLockFailed { .. }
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
        Error::NoRemote { root: d() },
        Error::AmbiguousCheckout { choices: d() },
        Error::UnknownPick {
            pick: d(),
            choices: d(),
        },
        Error::UnknownSelection { name: d() },
        Error::PatchNotUsed { detail: d() },
        Error::PatchedLock { detail: d() },
        Error::DirtyCheckout {
            repo: d(),
            path: d(),
        },
        Error::DetachedCheckout {
            repo: d(),
            path: d(),
        },
        Error::DivergedCheckout {
            repo: d(),
            path: d(),
            upstream: d(),
            tip: d(),
        },
        Error::RepinLockFailed { detail: d() },
        Error::RepinWouldSplit { splits: d() },
        Error::RepinBehindPin {
            repo: d(),
            pin: d(),
            head: d(),
            path: d(),
        },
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
            (Error::NoRemote { root: "r".into() }, errmsg::NO_REMOTE),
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
            (
                Error::DirtyCheckout {
                    repo: "r".into(),
                    path: "p".into(),
                },
                errmsg::DIRTY_CHECKOUT,
            ),
            (
                Error::DetachedCheckout {
                    repo: "r".into(),
                    path: "p".into(),
                },
                errmsg::DETACHED_CHECKOUT,
            ),
            (
                Error::DivergedCheckout {
                    repo: "r".into(),
                    path: "p".into(),
                    upstream: "u".into(),
                    tip: "t".into(),
                },
                errmsg::DIVERGED_CHECKOUT,
            ),
            (
                Error::RepinLockFailed { detail: "d".into() },
                errmsg::REPIN_LOCK_FAILED,
            ),
            (
                Error::RepinWouldSplit { splits: "s".into() },
                errmsg::REPIN_WOULD_SPLIT,
            ),
            (
                Error::RepinBehindPin {
                    repo: "r".into(),
                    pin: "p".into(),
                    head: "h".into(),
                    path: "/x".into(),
                },
                errmsg::REPIN_BEHIND_PIN,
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
    fn test_the_unpushed_head_warning_renders_from_the_catalog() {
        let w = Warning::UnpushedHead {
            repo: "rust-support".into(),
            rev: "abc123".into(),
            detail: "2 commits ahead of origin/main".into(),
        };

        let message = catalog().render(&w).unwrap();

        assert_eq!(w.code(), "local-pins-unpushed-head");
        assert!(message.contains(errmsg::UNPUSHED_HEAD), "{message}");
        for part in ["rust-support", "abc123", "2 commits ahead of origin/main"] {
            assert!(message.contains(part), "{message}");
        }
    }

    #[test]
    fn test_the_would_split_refusal_renders_from_the_catalog_and_is_refused() {
        let e = Error::RepinWouldSplit {
            splits: "rust-support at aaa, bbb (taskloom 0.1.0 (taskloom))".into(),
        };

        let message = catalog().render(&e).unwrap();

        assert_eq!(e.code(), "local-pins-repin-would-split");
        assert!(message.contains(errmsg::REPIN_WOULD_SPLIT), "{message}");
        assert!(message.contains("taskloom 0.1.0"), "{message}");
        assert_eq!(e.exit(), Exit::REFUSED);
    }

    #[test]
    fn test_repin_refusals_are_refused_and_a_lock_failure_failed() {
        let at = || ("r".to_string(), "p".to_string());
        let (repo, path) = at();
        assert_eq!(Error::DirtyCheckout { repo, path }.exit(), Exit::REFUSED);
        assert_eq!(
            Error::RepinLockFailed { detail: "".into() }.exit(),
            Exit::FAILED
        );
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
