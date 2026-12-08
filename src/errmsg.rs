//! The fixed English of the errors, as their catalog messages
//! (`locales/en-US/messages.ftl`) say it; tests match on these.

pub const NOT_A_CARGO_PROJECT: &str = "no Cargo.toml in this directory";
pub const CARGO_METADATA_FAILED: &str = "cargo metadata failed";
pub const BAD_METADATA: &str = "could not read cargo metadata output";
pub const BAD_CONFIG: &str = "could not parse the local-pins config file";
pub const BAD_CARGO_CONFIG: &str = "could not parse .cargo/config.toml";
pub const NO_REMOTE: &str = "has no git remote to key its config entry by";
pub const AMBIGUOUS_CHECKOUT: &str = "more than one local checkout matches; choose one with --pick";
pub const UNKNOWN_PICK: &str = "--pick names no matching checkout";
pub const UNKNOWN_SELECTION: &str = "names no git dependency or repository of this project";
pub const PATCH_NOT_USED: &str = "cargo did not use a generated patch";

/// Not an error: the report's note on a checkout older than the pin.
pub const BEHIND_PIN: &str = "is behind the pinned version";
pub const PATCHED_LOCK: &str = "carries the local-pins patch (local paths), not the pins";
/// Not an error: the report's note that apply edited a config file.
pub const INCLUDE_ADDED: &str =
    "added the optional include of local-pins.toml to .cargo/config.toml";
pub const GITIGNORE_ADDED: &str = "added /.cargo/local-pins.toml to .gitignore";

pub const DIRTY_CHECKOUT: &str = "has uncommitted changes to tracked files";
pub const DETACHED_CHECKOUT: &str = "is on a detached HEAD";
pub const DIVERGED_CHECKOUT: &str = "has diverged from its remote's default branch";
pub const REPIN_LOCK_FAILED: &str = "cargo update could not move Cargo.lock to the new pins";
/// Not an error: repin's warning on a pinned HEAD the remote lacks.
pub const UNPUSHED_HEAD: &str = "is not pushed";
/// What a split's holders read when the lock shows no package depending on the old rev.
pub const NO_HOLDERS: &str = "no package the lock shows";
pub const REPIN_WOULD_SPLIT: &str =
    "would leave Cargo.lock holding a repository at more than one rev";
pub const REPIN_BEHIND_PIN: &str = "the checkout is behind the pin";
/// Not an error: the one stderr line of a hook form with no dependency to act on.
pub const NOTHING_TO_DO: &str =
    "nothing to do: no dependency is configured for this project and no patch is applied here";
/// Not an error: the stderr line naming the tracked files apply edited.
pub const EDITED_TRACKED: &str = "edited tracked files (commit them or revert)";
/// Not an error: the one stderr line of `repin` with no name and no target set.
pub const REPIN_NO_TARGET: &str = "nothing to repin: no dependency is configured for this project and no patch is applied here; name them: `repin NAME...`, or set targets with `config add`";
/// Not an error: the stderr line of `repin --stage` for each pin it moved.
pub const REPINNED: &str = "repinned";
/// Not an error: the stderr line of a hook form that skipped a dependency.
pub const SKIPPED_AMBIGUOUS: &str =
    "several checkouts match: pick one with --pick, `config add`, or pair a branch";
/// Not an error: what a walk up that stops early costs, as `config show` says it.
pub const WALK_UP_TRADE_OFF: &str = "the walk keeps going while a target dependency's checkouts leave its choice open, and stops once each is decided or the whole home is covered: farther checkouts are not seen after that; pairing and labels choose among those found";
