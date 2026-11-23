# Messages for local-pins' errors. Each id is an error's code without the
# crate's name, which the build prefixes (diagnostic::build); the variables
# are its args. Each holds its errmsg constant's text.

not-a-cargo-project = no Cargo.toml in this directory or any above it: { $ext_err_txt }
cargo-metadata-failed = cargo metadata failed: { $ext_err_txt }
bad-metadata = could not read cargo metadata output: { $ext_err_txt }
bad-config = could not parse the local-pins config file: { $ext_err_txt }
bad-cargo-config = could not parse .cargo/config.toml: { $ext_err_txt }
ambiguous-checkout = more than one local checkout matches; choose one with --pick:{ $choices }
unknown-pick = --pick names no matching checkout: { $pick }{ $choices }
unknown-selection = { $name } names no git dependency or repository of this project
patch-not-used = cargo did not use a generated patch: { $ext_err_txt }
patched-lock = Cargo.lock resolves git dependencies from a local path, not their pins ({ $locks }); run `cargo local-pins clear` and stage Cargo.lock again
io-failed = { $what } failed: { $ext_err_txt }
