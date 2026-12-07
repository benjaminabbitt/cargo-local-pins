# Messages for local-pins' errors. Each id is an error's code without the
# crate's name, which the build prefixes (diagnostic::build); the variables
# are its args. Each holds its errmsg constant's text.

not-a-cargo-project = no Cargo.toml in this directory or any above it: { $ext_err_txt }
cargo-metadata-failed = cargo metadata failed: { $ext_err_txt }
bad-metadata = could not read cargo metadata output: { $ext_err_txt }
bad-config = could not parse the local-pins config file: { $ext_err_txt }
bad-cargo-config = could not parse .cargo/config.toml: { $ext_err_txt }
no-remote = { $root } has no git remote to key its config entry by; add a remote, or use --every-project
ambiguous-checkout = more than one local checkout matches; choose one with --pick:{ $choices }
unknown-pick = --pick names no matching checkout: { $pick }{ $choices }
unknown-selection = { $name } names no git dependency or repository of this project
patch-not-used = cargo did not use a generated patch: { $ext_err_txt }
patched-lock = Cargo.lock resolves git dependencies from a local path, not their pins ({ $locks }); run `cargo local-pins clear` and stage Cargo.lock again
io-failed = { $what } failed: { $ext_err_txt }
dirty-checkout = the checkout of { $repo } ({ $path }) has uncommitted changes to tracked files; commit or discard them, then repin
detached-checkout = the checkout of { $repo } ({ $path }) is on a detached HEAD; check out its branch, then repin
diverged-checkout = the checkout of { $repo } ({ $path }) has diverged from its remote's default branch { $upstream } (tip { $tip }); reconcile them, then repin
repin-lock-failed = cargo update could not move Cargo.lock to the new pins, and nothing was changed: { $ext_err_txt }
unpushed-head = { $repo } { $rev } is not pushed ({ $detail }); pinned anyway, and pushing this project is refused until { $repo } is pushed
repin-would-split = repin changed nothing: moving the pins would leave Cargo.lock holding a repository at more than one rev, and cargo builds both copies side by side (a type that crosses between them fails to compile, a static or registry in them is duplicated): { $splits }; repin the holders first, then repin this
repin-behind-pin = repin changed nothing: it would move the pin of { $repo } backwards: the pin is { $pin } and the checkout ({ $path }) is at { $head }, an ancestor of it, so the checkout is behind the pin; fetch and fast-forward { $path }, then repin
