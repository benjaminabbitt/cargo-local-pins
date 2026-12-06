# cargo-local-pins

Develop a Rust project against local checkouts of the repositories it pins by
git `rev`, and move those pins, without hand-editing `Cargo.toml` or leaving a
machine-local path in a commit.

- `cargo local-pins` patches pinned git dependencies with local checkouts,
  through a gitignored `.cargo/local-pins.toml` that `.cargo/config.toml`
  includes (optionally, so a clone without it builds).
- `cargo local-pins repin` moves each pinned `rev` (in every manifest of the
  workspace, and in `Cargo.lock`) to the HEAD of a local checkout.
- Run from git hooks, the two directions need no hand ceremony: a commit
  carries the new pins and an unpatched lock, and the working tree is patched
  again afterwards.

Licence: Apache-2.0 OR BSD-3-Clause.

## Install

    cargo install --git https://github.com/benjaminabbitt/cargo-local-pins --locked

or, from a checkout, `cargo install --path . --locked` (`just install`). Cargo
runs it as `cargo local-pins`.

Checkouts are found under a search path: `search_paths = ["~/workspace"]` in
`$XDG_CONFIG_HOME/local-pins/config.toml` (default: the home directory), or
`--search-path DIR` per run. A checkout is matched to a dependency by its git
remotes, whatever they are called.

## Apply

    cargo local-pins [NAME]... [--pick [KEY=]LABEL]... [--yes] [--dry-run]
    cargo local-pins scan        # the checkouts on the search path
    cargo local-pins clear       # remove the patch; restore the pre-patch Cargo.lock
    cargo local-pins check       # refuse a staged or committed Cargo.lock a patch rewrote

`NAME` is a repository (its URL's last segment) or a crate. With several
checkouts of one repository, `--pick LABEL` (any run of the checkout's path
components) or `--pick REPO=LABEL` / `--pick CRATE=LABEL` chooses; on a terminal
it asks. Off a terminal it writes only with `--yes`, and refuses (exit 48) an
ambiguity.

## Repin

    cargo local-pins repin [NAME]... [--pick [KEY=]LABEL]... [--stage] [--dry-run]

Moves each selected repository's pinned `rev` to its chosen checkout's HEAD:
every manifest of the workspace that pins it (edited in place, comments and
spacing kept), then `Cargo.lock` with `cargo update -p`. Names and picks are
read as `apply` reads them (`CRATE=LABEL` chooses the checkout of the crate's
whole repository: a pin is one rev per repository). A repository with no local
checkout keeps its pin.

- Refused (exit 48, nothing written): a checkout with uncommitted changes to
  tracked files (`local-pins-dirty-checkout`), on a detached HEAD
  (`local-pins-detached-checkout`), or diverged from its remote's default
  branch (`local-pins-diverged-checkout`).
- Warned (`local-pins-unpushed-head`, on stderr, exit 0): a HEAD the remote
  does not have is pinned anyway, and the lock resolves from the local
  checkout. Push the dependency before pushing this project. Judged from the
  last fetch: repin fetches nothing.
- `cargo update` failing (exit 32, `local-pins-repin-lock-failed`) puts every
  file back.
- `--stage` runs `git add` on exactly the files repin changed (the manifests,
  and `Cargo.lock` when git tracks it), so it works as a pre-commit hook under
  any hook manager. It never prompts.

### With local pins applied

The committed lock must hold the real git sources, whatever the working tree
is patched to. Repin therefore resolves the lock from the lock saved before the
patch (`apply` keeps it in `.git/local-pins/` for `clear`), with the patch file
set aside while cargo runs, then puts the patch file back and makes the new
unpatched lock the saved one (so `clear` restores a lock matching the repinned
manifests). The working `Cargo.lock` is left unpatched; `cargo local-pins
--reapply` (or any cargo command) patches it again.

`apply` also refreshes the saved lock whenever it finds an unpatched
`Cargo.lock` (a checkout or merge brought one in).

With several checkouts and no `--pick`, repin keeps the one the patch file
already points into.

## Git hooks

`cargo local-pins --reapply` is `apply` for a hook: it does nothing unless local
pins are already applied, never prompts, writes without `--yes`, says nothing
when it works, and when it cannot (an ambiguity, a failed patch) prints one line
on stderr and exits 0. So it never blocks a checkout or a commit, and a clone
that never applied local pins is left alone.

The verbs know nothing of any hook manager. Wire them in either of these ways.

### lefthook

```yaml
pre-commit:
  commands:
    repin:
      run: cargo local-pins repin --stage
    lock:
      run: cargo local-pins check
post-commit:
  commands:
    reapply:
      run: cargo local-pins --reapply
post-checkout:
  commands:
    reapply:
      run: cargo local-pins --reapply
post-merge:
  commands:
    reapply:
      run: cargo local-pins --reapply
```

then `lefthook install`. (Git runs post-checkout for a file checkout too; the
manual script below skips those, which costs a cargo run each.)

### Without lefthook

Executable scripts in `.git/hooks/` (shared by every worktree of a clone):

```sh
# .git/hooks/pre-commit
#!/bin/sh
cargo local-pins repin --stage && cargo local-pins check
```

```sh
# .git/hooks/post-commit, and the same for post-merge
#!/bin/sh
cargo local-pins --reapply || true
```

```sh
# .git/hooks/post-checkout
#!/bin/sh
[ "$3" = 1 ] || exit 0
cargo local-pins --reapply || true
```

`cargo local-pins check` after `repin --stage` catches a `git commit -a` that
would take a patched lock.

## Development

    just check          # fmt-check, clippy -D warnings, tests
    just hooks-install  # this repository's own hooks (lefthook.yml)

`.devcontainer/` builds an image with the toolchain, `just` and `lefthook`.
Exit codes: 0 done, 32 failed, 48 refused.
