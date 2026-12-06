# local-pins task runner. Requires a Rust toolchain via rustup.
TOP := `git rev-parse --show-toplevel`

# Install cargo-local-pins into $CARGO_HOME/bin (run as `cargo local-pins`).
install:
    cargo install --path {{TOP}} --locked --force

build:
    cargo build --manifest-path {{TOP}}/Cargo.toml

test +ARGS="":
    cargo test --manifest-path {{TOP}}/Cargo.toml {{ARGS}}

lint:
    cargo clippy --manifest-path {{TOP}}/Cargo.toml --all-targets -- -D warnings

fmt:
    cargo fmt --manifest-path {{TOP}}/Cargo.toml

fmt-check:
    cargo fmt --manifest-path {{TOP}}/Cargo.toml -- --check

check: fmt-check lint test

# Wire lefthook's git hooks (lefthook.yml) into .git/hooks. Worktrees share
# .git/hooks, so this is once per clone. Needs lefthook.
hooks-install:
    lefthook install
