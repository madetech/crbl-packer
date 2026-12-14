# Workspaces: `init`, `new`, `add`, `remove`, `upgrade`, and argument-less `build`/`check` — design

Date: 2026-12-14
Status: approved 2026-12-14

## Intent

crbl-packer should feel like uv or poetry: one `init` that adopts an existing repository, then
short commands that work from anywhere inside it. The driving case is a private repository that
already has a directory of Cribl pack sources (named `src/`) and Terraform that deploys those
packs into production Cribl. Some packs attach the open-source OCSF mapping packs to specific
pipelines (see `2026-12-14-remote-deps-design.md`).

Today crbl-packer knows one pack at a time: every command takes an explicit pack path, `build`
needs an explicit `-o`, and a repository of packs needs its own script to loop over them.

The approach is **by convention**: the layout is fixed, and exactly one thing can be configured —
the name of the directory that holds the packs, because the existing repository calls it `src`.

## Goals

- `crbl-packer init` adopts an existing repository without touching any pack source.
- `crbl-packer build` with no arguments builds every pack in the repository to `dist/<name>.crbl`,
  a git-ignored directory Terraform can point at with stable paths.
- `crbl-packer check` with no arguments validates every pack and writes nothing.
- `add`, `remove` and `upgrade` manage a pack's dependencies by name from anywhere in the repo.
- `new <name>` scaffolds an empty pack in the packs directory.
- Everything that works today keeps working: `build <SRC> -o <OUT>`, `check <SRC>`, and
  `install`.

## Non-goals

- Configuration beyond the packs directory name: no configurable output directory, output
  naming, member lists, include/exclude globs.
- Workspace-level (shared) dependencies. Dependencies stay per pack.
- A lockfile. A `url` dependency's `sha256` already pins it.
- Generating or editing Terraform.
- Private GitHub repositories (unchanged from the remote-deps design).
- Nested workspaces.

## Anti-goals

- `init` (or any workspace command) modifying files inside a pack source, other than `add`,
  `remove` and `upgrade` editing that pack's `crbl-packer.yml`.
- A partially updated `dist/` after a failed `build`: Terraform must never deploy a mix of new and
  old outputs from one run.
- The root file growing into a second manifest format.

## Approaches

1. **Workspace layer over the existing single-pack engine (chosen).** A new module finds the root
   and the member packs and runs the existing `build_pack_with` per pack; `add`/`upgrade` reuse the
   GitHub release lookup, checksum cross-check and text-level manifest editing that `install`
   already has. Smallest change; the engine is untouched.
2. **One root manifest holding every pack's dependencies.** Rejected: dependencies attach to
   specific packs' pipelines, so they belong with the pack, and a pack would stop being
   self-contained (buildable with `build <SRC> -o`).
3. **`init` generates a Makefile/script around today's commands.** Rejected: cheap, but there is no
   workspace-aware `add`/`upgrade`, which is the uv/poetry experience being asked for.

## Layout (decided)

```
repo/
  crbl-packer.yml          workspace root marker, written by init
  .gitignore               init adds dist/
  <packs-dir>/             default packs/; the existing repo uses src/
    acme-firewall/         a member: a directory with package.json at its root
      package.json
      default/...
      crbl-packer.yml      that pack's deps (only if it has any) — unchanged format
    acme-edr/
  dist/                    git-ignored, owned by crbl-packer
    acme-firewall.crbl
    acme-edr.crbl
```

### Root file

```yaml
workspace:
  packs: src     # optional; default "packs"
```

- The root file and the per-pack manifest share the name `crbl-packer.yml`. A file is the
  workspace root if it has a top-level `workspace:` key. A root file has only that key (any other
  top-level key is `manifest-invalid`); `workspace:` has only `packs`. `workspace: {}` (or
  `workspace:` with no value) means the default.
- `packs` is a relative path, one or more components, inside the root; absolute paths and `..`
  are refused.
- A per-pack `crbl-packer.yml` keeps its current format; a `workspace:` key in it is not allowed
  (`manifest-invalid`), so the two never blur.

### Finding the root

Walk up from the current directory to the nearest directory whose `crbl-packer.yml` has a
`workspace:` key. Per-pack manifests passed on the way are skipped. No root found → workspace
commands fail with `error: no crbl-packer workspace here (run crbl-packer init)`, exit 1.

### Members

A member is an immediate subdirectory of the packs directory that contains `package.json`.
Dot-directories are skipped. Other subdirectories are ignored silently. The member's name is its
directory name. Members are processed in name order.

### Selecting a pack (`--pack`)

`add`, `remove` and `upgrade` take `--pack <name>`; without it, if the current directory is
inside a member, that member is used. For `add` and `remove` only: otherwise, if the workspace has
exactly one member, that one is used; otherwise
`error: more than one pack; pass --pack <name> (one of: a, b, c)`, exit 1.

`build` and `check` also take `--pack`, but without it they always cover the **whole workspace**,
even when run inside a member *(my call: a local `build` then produces the same complete `dist/`
Terraform sees; `--pack` narrows explicitly)*. An unknown
name is `error: no pack named <name> in <packs-dir>/ (one of: ...)`, exit 1.

## Commands

### `crbl-packer init [--packs <dir>]`

Run in the directory that becomes the root.

1. If `./crbl-packer.yml` exists with a `workspace:` key: print `already initialised (packs: <dir>)`,
   exit 0, change nothing. If it exists without one (it is a pack manifest): refuse, exit 1 —
   that directory is a pack, not a repository root.
2. Choose the packs directory: `--packs <dir>` if given (must exist). Else `packs/` if it exists.
   Else the immediate subdirectories (not dot-dirs, not `dist`) of the root that contain at least
   one member: exactly one → that; none → `packs` (created empty); more than one →
   `error: several directories hold packs (a, b); pass --packs <dir>`, exit 1.
3. Write `crbl-packer.yml`: `workspace: {}` when the directory is `packs`, otherwise
   `workspace:\n  packs: <dir>\n`.
4. Ensure `dist/` is ignored: append a `dist/` line to `.gitignore` (create it if missing) unless a
   line already reads `dist`, `dist/`, `/dist` or `/dist/`.
5. Print what it did and the members it found, e.g.
   `initialised workspace (packs: src, 4 packs: acme-edr, acme-firewall, ...)`.

`init` never writes inside the packs directory (except creating an empty `packs/` when there was
nothing to adopt).

### `crbl-packer build [--pack <name>] [--deny-warnings]`

No positional `SRC` → workspace mode. With `SRC` the command is today's single-pack build and `-o`
stays required.

- Builds every member (or only `--pack`) with `build_pack_with`, all in memory first.
- Diagnostics print as today, with the file shown relative to the workspace root so the pack is
  visible (`error[unknown-alias] src/acme-edr/default/pipelines/route.yml: ...`).
- If any member has an error (or a warning with `--deny-warnings`): exit 1, `dist/` unchanged.
- Otherwise write each `dist/<name>.crbl` atomically (temp file + rename, as today) and print
  `wrote dist/<name>.crbl` per pack. Then, in a whole-workspace build (no `--pack`), remove any
  other `*.crbl` directly in `dist/` (a pack deleted or renamed since). Other files in `dist/` are
  left alone. `dist/` is created if missing.
- Zero members: print `no packs in <packs-dir>/`, exit 0 (stale `.crbl` files are still removed).

Renames happen only after every pack has built, so a failed run leaves `dist/` as it was; a crash
mid-rename can leave some new and some old files, which the next successful build corrects.

### `crbl-packer check [--pack <name>] [--deny-warnings]`

No `SRC` → validate every member (or `--pack`), same diagnostics and exit codes as `build`,
writes nothing.

### `crbl-packer new <name>`

Creates `<packs-dir>/<name>/` with:

- `package.json`: `{"name": "<name>", "version": "0.1.0", "displayName": "<name>", "description": ""}`
- `default/pipelines/route.yml`: an empty route table (`id: default`, `routes: []`) — the builder
  confirms the minimal content Cribl accepts on import (the e2e suite can check it).

Names follow the alias rules (lowercase letters, digits, `-`, `_`, start/end alphanumeric, no
`__`) so a pack can later be used as a dependency under its own name. An existing directory is
refused. No `crbl-packer.yml` is written (a pack with no deps needs none). Prints
`created <packs-dir>/<name>`.

### `crbl-packer add <alias> <owner>/<repo>[@<tag>] [--pack <name>] [--asset <name>]`

`install` with workspace pack selection. With `@<tag>`, identical to today's `install` (asset
choice, checksum cross-check, `.crbl` validation, cache, text-level upsert, replacing an existing
alias). Without a tag: the repository's latest release (GitHub `releases/latest`, which excludes
drafts and pre-releases). Prints the existing `installed ...` line with the tag it resolved.

For a repository that publishes several packs under separate tag series (as
`madetech/cribl-ocsf-mapping-jamf-protect-alerts` does), "latest" may be another pack's release;
`--asset` and the usual "more than one .crbl" error still apply, and the README tells the user to
give the tag for such repos.

### `crbl-packer remove <alias> [--pack <name>]`

Removes the alias's entry from the pack's `crbl-packer.yml` by text editing (comments and other
entries kept, same refusal rules as the upsert). If it was the last entry, `deps:` becomes
`deps: {}`. Unknown alias or no manifest → error, exit 1. Prints `removed <alias> from <pack>`.
It does not check whether the pack still references `@<alias>/...`; the next `check` reports
those as `unknown-alias`.

### `crbl-packer upgrade [<alias>] [--pack <name>]`

Scope: with `--pack` (or inside a member) that pack; otherwise every member. With `<alias>`,
only that dependency: packs in scope without that alias are skipped silently, and it is an error
only if no pack in scope has it *(my call: dependencies are per pack, so `upgrade gh` from the root
must work when only some packs use `gh`)*.

For each `url` dependency in scope:

- If its URL is not a GitHub release download URL
  (`https://github.com/<owner>/<repo>/releases/download/<tag>/<asset>`): skip with
  `note: <pack>/<alias> is not a GitHub release, skipped`. `path` dependencies are skipped silently.
- Otherwise find the newest release **in the same tag series**: the tag's prefix is everything
  before its trailing version (`v?<digits>(.<digits>)*` plus an optional `-<prerelease>` suffix),
  so `v1.0.0` has prefix `""` and `alerts-v0.6.1` has prefix `alerts-`. Candidates are
  non-draft, non-prerelease releases whose tag has the same prefix, a version, and **no**
  `-<prerelease>` suffix (a mis-flagged `-rc` tag is never picked). Versions compare semver-style:
  numeric components first, and a suffixed version sorts below the same numbers without one, so a
  dependency pinned to `v1.0.0-rc.1` upgrades to `v1.0.0` *(my call)*. Release listing uses the
  API's first 100 releases (documented limit).
- Asset in the new release: the name made by replacing the old version text in the old asset name
  with the new version (`cc-jamf-protect-alerts-ocsf-0.6.1.crbl` → `...-0.7.0.crbl`); if that
  asset doesn't exist, the release's only `.crbl`; otherwise an error naming the candidates.
- Newer release found → install it exactly as `add` does (download, cross-check, validate, cache,
  upsert) and print `upgraded <pack>/<alias>: <old-tag> -> <new-tag>`. Not newer →
  `<pack>/<alias>: up to date (<tag>)`.
- Any failure for one dependency prints `error: <pack>/<alias>: ...`, leaves that pack's manifest
  untouched for that alias, carries on with the rest, and makes the exit code 1.

### `install`

Kept, unchanged (positional `[SRC]`, tag required), and hidden from `--help`.

## Edge cases settled here

- Workspace commands run outside a workspace: the error above. Single-pack `build <SRC> -o` and
  `check <SRC>` need no workspace.
- Two members can't collide in `dist/`: names are directory names in one directory.
- A member whose `package.json` `name` differs from its directory name builds as
  `dist/<dir>.crbl` with a new warning `pack-name-mismatch` (Cribl identifies an imported pack by
  `name`, so a mismatch is likely a mistake; `--deny-warnings` makes it fatal) *(my call)*.
- A member whose `crbl-packer.yml` references another member by `path: ../other` works as today.
- `--pack` on `build` writes only that pack and does no stale cleanup.
- `dist/` is always `<root>/dist`, even when the packs directory is nested.

## Left to the builder

- Module boundaries (suggested: `workspace.rs` for root/member discovery and selection,
  `upgrade.rs` for tag-series logic, `manifest_edit::remove_dep` beside `upsert_url_dep`).
- How `add` shares code with `install` (refactor `install` to take a resolved pack directory).
- Clap shape for the optional `SRC` on `build`/`check` (e.g. `-o` required iff `SRC` given).
- Test strategy: the existing loopback GitHub stub covers `add`/`upgrade`; workspace tests use
  temp directories.
- README: a new "Workspaces" section ahead of the single-pack docs, and the CLI list updated.
