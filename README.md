# cargo-local-pins

Develop a Rust project against local checkouts of the repositories it pins by
git `rev`, and move those pins, without hand-editing `Cargo.toml` or leaving a
machine-local path in a commit.

- `cargo local-pins` patches pinned git dependencies with local checkouts,
  through a gitignored `.cargo/local-pins.toml` that `.cargo/config.toml`
  includes (optionally, so a clone without it builds).
- `cargo local-pins repin` moves each pinned `rev` (in every manifest of the
  workspace, and in `Cargo.lock`) to the HEAD of a local checkout.
- A per-developer home config says which dependencies are developed locally,
  per consumer project, and a fixed order (below) picks the checkout of each
  in every worktree, a short-lived one included.
- Run from git hooks, the two directions need no hand ceremony: a commit
  carries the new pins and an unpatched lock, and the working tree is patched
  again afterwards.

Licence: Apache-2.0 OR BSD-3-Clause.

## Install

    cargo install --git https://github.com/benjaminabbitt/cargo-local-pins --locked

or, from a checkout, `cargo install --path . --locked` (`just install`). Cargo
runs it as `cargo local-pins`.

A checkout is matched to a dependency by its git remotes, whatever they are
called. Where checkouts are searched for, and which dependencies are developed
locally, is the home config (next).

## The home config

`$XDG_CONFIG_HOME/local-pins/config.toml` (default
`~/.config/local-pins/config.toml`; the home is the account's, from the
password database, not `$HOME`) is one per developer, never part of a project:
a project's own file would be checked in and bind other developers. It is a
stamped, versioned document, hand- and agent-editable; every edit the tool
makes keeps your comments and order.

```toml
schema_version = 1
search_paths = ["~/workspace"]        # optional, see "Where checkouts are searched"

# Per consumer project, keyed by its canonical remote (every clone and
# worktree of the project shares the entry). dependency = checkout label.
[local."github.com/benjaminabbitt/ctxloom"]
rust-support = "rust-support/main"

# "*" is every project; a project's own entry wins, per dependency.
[local."*"]
harp = "harp/main"
```

A dependency is a repository (its URL's last segment) or a crate; a label is
read as `--pick` reads it (any run of the checkout's path components). A key
in `[local]` that names nothing in a project is ignored there, so `"*"` can
list dependencies only some projects have.

    cargo local-pins config add DEP --pick LABEL [--every-project]
    cargo local-pins config search-path add DIR
    cargo local-pins config show [NAME]... [--pick [KEY=]LABEL]...

`config add` writes the entry under this project's remote (exit 48,
`local-pins-no-remote`, when it has none: use `--every-project`, which writes
under `"*"`), creating the file stamped when it is absent. `config show`
prints, for this worktree, each dependency, the checkout chosen and WHICH RULE
of the order chose it, the config entry the label came from, and how
checkouts are searched for; `--format json` for a script.

The file as it was before versions (no `schema_version`, `search_paths`
alone) is read as it is and lifted by an upcaster; the first edit stamps it
and keeps the old bytes beside it as `config.toml.pre-0`.

### Where checkouts are searched for

If `search_paths` is set (or `--search-path DIR` is given) exactly those roots
are searched, whole, with no walk up.

If none is set, the search walks up, one level at a time, and stops early:

1. the start (the project's workspace root, else the working directory) and
   everything under it;
2. then each ancestor's OTHER children (never one already scanned), nearest
   ancestor first, so checkouts beside the project come before those further
   away, until the account's home (the password database's, not `$HOME`) is
   reached; it never goes above it, and a project outside the home is searched
   from its own root only;
3. and it STOPS for a dependency as soon as the checkouts found settle which
   one it gets (an explicit pick, the sticky patch, branch pairing, the
   config's label, or only one checkout), or at the home.

While a dependency's checkouts are still ambiguous under those rules (say, a
crowd of worktrees on other branches beside the project, with the primary on
the configured branch farther up) the walk keeps going outward, up to the
whole home. Once every dependency is settled a farther duplicate is not seen,
which keeps the common case cheap in a large home; to reach it anyway, set
`search_paths` (or `--search-path`). A dependency found nowhere, or left
ambiguous, sends the walk all the way to the home. `cargo local-pins scan`
lists the whole walk. Labels are relative to the top of the search (the
explicit root, or the home), so they do not change with where you run from.
`config show` says which mode applied, the highest directory a walk reached,
whether it went all the way, and the trade-off.

## Which dependencies, and which checkout

With no `NAME`, `apply`, `--reapply` and `repin` act on the TARGET SET: the
dependencies the config lists for this project (its entry, else `"*"`) plus
those this worktree's patch already holds, and nothing else. A dependency that
has a checkout but is in neither is left alone. Explicit `NAME`s work for
anything. The one exception is a plain `cargo local-pins` (not a hook) in a
project with no config entry and no patch, which offers every git dependency
as it always did.

For each dependency, the first of these that decides wins:

1. an explicit `--pick` (or `REPO=LABEL` / `CRATE=LABEL`);
2. this worktree's existing patch (sticky: what was last chosen here);
3. BRANCH PAIRING: the dependency's checkout on the same branch as this
   worktree, if exactly one (two are ambiguous; a detached `HEAD` pairs with
   nothing);
4. the config's label for this project, else the `"*"` label;
5. the PRIMARY: when the checkouts left are one main checkout and only its own
   linked worktrees, the main checkout;
6. otherwise: the only checkout there is, or ambiguity: the hook forms
   (`--reapply`, `repin --stage`) skip that dependency with one stderr line
   and carry on with the rest; interactive use prompts; the plain
   `cargo local-pins` of an unconfigured project (above) skips it with a
   `skip` line naming every candidate and patches the rest; otherwise a script
   without a terminal is refused (exit 48).

`config show` names the rule (`pick`, `patch`, `branch`, `config-project`,
`config-every-project`, `primary`, `only-checkout`, or `ambiguous`).

## Apply

    cargo local-pins [NAME]... [--pick [KEY=]LABEL]... [--yes] [--dry-run]
    cargo local-pins scan        # the checkouts on the search path
    cargo local-pins clear       # remove the patch; restore the pre-patch Cargo.lock;
                                 # take back the include and .gitignore line apply added
    cargo local-pins check       # refuse a staged or committed Cargo.lock a patch rewrote

`NAME` is a repository (its URL's last segment) or a crate; with none, the
target set (above). With several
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
- Refused (exit 48, nothing written, `local-pins-repin-would-split`): moving
  the pins would leave `Cargo.lock` holding a repository repin moved at more
  than one rev, where it held it at one, because a dependency (angzarr,
  taskloom, harp, ...) pins the old rev itself. Cargo would build both copies
  side by side, and rustc fails where a type crosses between them. The message
  names the repository, its revs, and the packages (crate and repository) that
  pin the old rev: repin those first. With `--stage` the pins are left as they
  were, the message is one stderr line, and the exit is 0, so the commit goes
  on with the old, coherent pins. It is judged on the lock as it would be
  written, so `--dry-run`, which writes no lock, cannot give it. A repository
  the lock already held at two revs, or one repin did not move, is not
  refused.
- Refused (exit 48, nothing written, `local-pins-repin-behind-pin`): the
  checkout's HEAD is an ancestor of the rev already pinned, so repinning would
  move the pin backwards (the checkout was not fast-forwarded). The message
  names the repository, the pin, the checkout's HEAD and path; fetch and
  fast-forward the checkout, then repin. With `--stage` the pin is left, the
  message is one stderr line, and the exit is 0. A checkout that has diverged
  from the pin (neither an ancestor nor a descendant), or one that lacks the
  pin's commit, is pinned as before.
- `cargo update` failing (exit 32, `local-pins-repin-lock-failed`) puts every
  file back.
- `--stage` runs `git add` on exactly the files repin changed (the manifests,
  and `Cargo.lock` when git tracks it), so it works as a pre-commit hook under
  any hook manager. It never prompts, and says each pin it moved in one stderr
  line (`local-pins: repinned dep 0123abcd -> 4567ef01`), whatever the format,
  so a commit never repins unnoticed.

### With local pins applied

The committed lock must hold the real git sources, whatever the working tree
is patched to. Repin therefore resolves the lock from the lock saved before the
patch (`apply` keeps it in `.git/local-pins/` for `clear`), with the patch file
set aside while cargo runs, then puts the patch file back and makes the new
unpatched lock the saved one (so `clear` restores a lock matching the repinned
manifests). The working `Cargo.lock` is left unpatched; `cargo local-pins
--reapply` (or any cargo command) patches it again.

With `--stage`, when nothing moves, the saved unpatched lock is still put into
the index (the index git hands the hook, so a `git commit -a` takes it), while
the working `Cargo.lock` stays patched so building keeps using the checkouts.
With no patch applied nothing is staged. So the pre-commit hook alone keeps a
patched lock out of the commit.

`apply` also refreshes the saved lock whenever it finds an unpatched
`Cargo.lock` (a checkout or merge brought one in).

Repin chooses checkouts by the same order as apply, so with several and no
`--pick` it keeps the one this worktree's patch already points into, and a
branch of the same name pairs.

Repin rewrites only the revs the workspace's own manifests declare. A git
dependency that is only transitive (pinned in a dependency's manifest, present
in `Cargo.lock`) is not rewritable from here: naming it is refused
(`local-pins-unknown-selection`, exit 48) and listing it in the config is
harmless. Its pin moves when its parent's does, through `cargo update`.

## A transient worktree, from creation to reaping

Short-lived worktrees (an agent's, a feature's) are the case the config, the
order and the hooks exist for. This is one of them end to end, with the live
example: ctxloom on branch `use-selector`, which pairs with the rust-support
worktree on branch `use-selector`.

**1. Created.** Make the dependency's worktree and the project's, on the same
branch name:

    git -C ~/workspace/rust-support/main worktree add -b use-selector ../use-selector
    git -C ~/workspace/ctxloom/main worktree add -b use-selector ../use-selector

The new project worktree has no `.cargo/local-pins.toml`, no saved lock: no
state at all, and `--reapply` used to do nothing there for want of one.

**2. post-checkout gets the pins.** Git runs `cargo local-pins --reapply`. The
target set is the config's dependencies for this project (`rust-support` in
the example) plus the patch's (none yet), so a fresh worktree is patched from
the config alone. For each dependency the order above decides: nothing is
explicit, there is no patch, and the rust-support checkout on `use-selector`
pairs (rule 3), beating the config's label `rust-support/main`, which would
have applied on any branch with no paired checkout (rule 4). Check it with
`cargo local-pins config show` (`rule: branch`). If two checkouts are on the
branch the dependency is skipped with one line (`skipped rust-support: several
checkouts match ...`) and the rest are patched; `--pick` once (the patch then
remembers it, rule 2) or fix the config.

Pairing and the config reach dependencies the project only pulls in
transitively too: if `harp` is pinned in rust-support's manifest and appears in
`Cargo.lock`, a `harp` checkout on `use-selector` pairs and is patched in
(cargo applies a `[patch]` anywhere in the graph), provided harp is in the
target set (listed in the config, or already patched).

**3. Work and commit.** Edit either side. At commit, `repin --stage` acts on
the same target set by the same order, moves each pin the workspace's
manifests declare to its chosen checkout's HEAD (refusing a dirty, detached or
diverged checkout, warning about an unpushed HEAD), stages exactly what it
changed, and the lock it stages is the unpatched one. A dependency that is only
transitive is not repinned: its pin lives in its parent's manifest, and moves
when that does. After the commit, post-commit re-applies the patch.

**4. Reaped.** `git worktree remove` deletes the worktree and, with it, every
trace: the patch file lives in the worktree, the saved lock under the
worktree's own git directory (`.git/worktrees/<name>/local-pins/`), and the
home config was never written by any of this. Nothing is left to clean, and
nothing in the shared clone remembers it.

## Git hooks

`cargo local-pins --reapply` is `apply` for a hook: it acts on the target set
(so it patches a fresh worktree from the config), never prompts, writes
without `--yes`, says nothing when it works, and prints one stderr line, then
exits 0, when it cannot (a failed patch), when it skips an ambiguous
dependency, or when there is nothing to do (no config entry and no patch). So
it never blocks a checkout or a commit, and a project nobody configured is
left alone.

Git exports `GIT_DIR` and its siblings into every hook, including in a linked
worktree. The verbs clear them before each git call (and before running cargo),
so each call is located only by its own directory and no `env -u GIT_DIR`
wrapper is needed. The one they keep is `GIT_INDEX_FILE`, where they read or
write the index: `repin --stage` puts the pins into the index the commit is
being made from, and `check` reads the staged locks from that same index (for
`git commit -a` or `git commit <paths>` it is a temporary one, not
`.git/index`).

The verbs know nothing of any hook manager. Wire them in either of these ways.
This repository's own `lefthook.yml` does exactly this, like any consumer.

### lefthook

```yaml
pre-commit:
  commands:
    repin:
      run: cargo local-pins repin --stage
post-commit:
  commands:
    reapply:
      run: cargo local-pins --reapply
post-checkout:
  commands:
    reapply:
      # {3} is 1 for a branch checkout, 0 for a file checkout (`git restore`,
      # `git checkout -- <file>`), which must not re-patch what it just restored.
      run: '[ "{3}" = 1 ] || exit 0; cargo local-pins --reapply'
post-merge:
  commands:
    reapply:
      run: cargo local-pins --reapply
```

then `lefthook install`. Git runs post-checkout for a file checkout too, and
both forms skip it: reapplying there would re-patch the very `Cargo.lock` a
`git restore` just put back, so a merge or `git worktree remove` then refuses
the tree as modified.

### Without lefthook

Executable scripts in `.git/hooks/` (shared by every worktree of a clone):

```sh
# .git/hooks/pre-commit
#!/bin/sh
cargo local-pins repin --stage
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

`repin --stage` is the whole pre-commit step: it leaves the unpatched lock
staged whenever a patch is applied, so a `git commit -a` cannot take a patched
one. `cargo local-pins check` is not a second hook command; it is a manual and
CI check that no staged or committed `Cargo.lock` was rewritten by a patch.

`check` reads every `Cargo.lock` git tracks, not only the project's own: the
patch reaches any cargo project nested in the tree (a test fixture crate with
its own lock), and building one there (an editor does) writes the patch into
its lock, as `[[patch.unused]]` entries or path-resolved packages. The refusal
names each lock and how to put it back: `cargo local-pins clear` for the
project's own, `git restore` for a nested one.

## JSON output

`--format json` (the default when stdout is not a terminal) prints one
document, the family's envelope, for an answer and for a failure alike:

```json
{ "tidemark": 1, "source": "local-pins", "type": "local-pins.cli.v1.Scan",
  "value": [ ... ], "notes": [], "error": null }
```

`type` names the value's schema (`Scan`, `Apply`, `Repin`, `Clear`, `Check`,
`Version`, `ConfigShow`, `ConfigWritten`, all under `local-pins.cli.v1.`);
`notes` holds what the command said and went on (repin's `unpushed-head`
warning and the hook form's `repin-would-split` line, each with its `code`); a failure is `type` and `value` null and `error` the
diagnostic (`error.code`, `error.message`, `error.ext.exit`), on stdout, with
the exit code as usual. Not envelopes: `loadout` (yaml, as the companion
protocol has it) and `hook pre-tool` (the host's own decision JSON).

## Development

    just check          # fmt-check, clippy -D warnings, tests
    just hooks-install  # this repository's own hooks (lefthook.yml)

`.devcontainer/` builds an image with the toolchain, `just` and `lefthook`.
Exit codes: 0 done, 32 failed, 48 refused.
