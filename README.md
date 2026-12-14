# crbl-packer

Cribl packs cannot depend on other packs. `crbl-packer` is a preprocessor: a pack *source* declares
the packs it reuses, and the tool builds one flat, importable `.crbl` with the dependencies
vendored in, namespaced, and wired up. Builds are deterministic (same inputs, byte-identical
`.crbl`). A dependency is a local path (a source directory or a `.crbl` file) or a remote `.crbl`
pinned by its sha256.

## Install

Each push to `main` publishes a pre-release named `v<MAJOR>.<MINOR>.<PATCH>-beta-<commit>`
(MAJOR.MINOR from `Cargo.toml`; PATCH is one more than the last full release). Pushing a `v*` tag
publishes a full release under that tag. Each release has a `.tar.gz` for
`x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl` (static) and `aarch64-apple-darwin`,
and a `SHA256SUMS`:

```
gh release download <tag> -R madetech/crbl-packer -p 'crbl-packer-*-x86_64-unknown-linux-musl.tar.gz' -p SHA256SUMS
sha256sum --ignore-missing -c SHA256SUMS
tar -xzf crbl-packer-*-x86_64-unknown-linux-musl.tar.gz
```

The binaries are not notarised by Apple. The macOS tarball carries `macos-adhoc-sign.sh`, which
clears the download quarantine flag and signs the binary ad hoc so this Mac will run it:

```
sh crbl-packer-<tag>-aarch64-apple-darwin/macos-adhoc-sign.sh
```

## Workspaces

A repository of packs is a *workspace*. One `init` adopts it; then short commands work from
anywhere inside it. Example: packs live in `src/`, and Terraform deploys the `.crbl` files from
`dist/`.

```
repo/
  crbl-packer.yml        workspace root, written by init
  .gitignore             init adds dist/
  src/                   the packs directory (default: packs/)
    acme-firewall/       a pack: a directory with package.json
      package.json
      crbl-packer.yml    its deps, only if it has any
    acme-edr/
  dist/                  git-ignored, owned by crbl-packer
    acme-firewall.crbl
    acme-edr.crbl
```

```
crbl-packer init
crbl-packer new acme-dns
crbl-packer add ocsf madetech/cribl-ocsf-mapping-github@v1.0.0 --pack acme-edr
crbl-packer build
```

Terraform then points at `dist/<pack>.crbl` (for example `file("${path.module}/dist/acme-edr.crbl")`).

The root `crbl-packer.yml` holds only the workspace key; `packs` is optional (default `packs`) and
is the one thing you can configure. It is a relative path inside the root, no `..`:

```yaml
workspace:
  packs: src
```

A pack's own `crbl-packer.yml` (see [Manifest](#manifest)) never has a `workspace:` key. Commands
find the root by walking up to the nearest `crbl-packer.yml` with one; outside a workspace they fail
with `error: no crbl-packer workspace here (run crbl-packer init)`. A pack is an immediate
subdirectory of the packs directory with a `package.json`; dot-directories are skipped and other
directories ignored. Packs are processed in name order.

**`init [--packs <dir>]`** - run in the repository root. Writes `crbl-packer.yml`, appends `dist/` to
`.gitignore` (created if missing, unless `dist` is already ignored), prints for example
`initialised workspace (packs: src, 4 packs: acme-edr, acme-firewall, ...)`, and never touches a
pack source. The packs directory is `--packs <dir>` (must exist), else `packs/` if it exists, else
the one subdirectory that holds packs (dot-directories, `dist`, `node_modules` and `target` are not
considered); with none it creates an empty `packs/`, with several it fails with
`several directories hold packs (a, b); pass --packs <dir>`. If the workspace already exists it
prints `already initialised (packs: <dir>)` and changes nothing; a `crbl-packer.yml` without
`workspace:` is a pack manifest and is refused. `init` also refuses, writing nothing, in a pack
(`this directory is a pack (package.json); run init at the repository root`) and anywhere below
an existing workspace root (`already inside the workspace at <path>`).

**`new <name>`** - creates `<packs-dir>/<name>/` with a `package.json` (version `0.1.0`) and an empty
`default/pipelines/route.yml`, and prints `created <packs-dir>/<name>`. The name follows the alias
rules (see [Manifest](#manifest)); an existing directory is refused.

**`build [--pack <name>] [--deny-warnings]`** and **`check [--pack <name>] [--deny-warnings]`** -
without `--pack` they always cover the whole workspace, even when run inside a pack; `--pack`
narrows to one. Diagnostics show files relative to the workspace root
(`error[unknown-alias] src/acme-edr/default/pipelines/route.yml: ...`). `build` is all-or-nothing:
every pack is built in memory first, and if any has an error (or a warning with `--deny-warnings`)
it exits 1 and leaves `dist/` as it was. Otherwise it writes `dist/<name>.crbl` (mode 0644,
atomically; `dist/` is created if missing) and prints `wrote dist/<name>.crbl` per pack. A
whole-workspace build then removes any other `*.crbl` directly in `dist/` (a pack deleted or
renamed); other files there are left alone, and `--pack` never removes anything. `dist/` must be a
real directory: a symlinked `dist/` (`dist/ is a symlink; crbl-packer owns dist/ and will not write
through it`), or a `dist/<name>.crbl` that exists but is not a regular file, is refused before
anything is written. With no packs it prints `no packs in <packs-dir>/`. `check` writes nothing.
A pack whose `package.json` `name` differs from its directory name is still built as
`dist/<dir>.crbl` but raises the `pack-name-mismatch` warning, since Cribl identifies an imported
pack by `name`.

**`add <alias> <OWNER>/<REPO>[@<TAG>] [--pack <name>] [--asset <NAME>]`** - pins a GitHub release
`.crbl` as a `url` + `sha256` dependency of a pack (same checks and output as the old `install`;
see [CLI](#cli)). With `@<TAG>` that release; without it the repository's latest release (GitHub's
`releases/latest`, so not drafts or pre-releases). A repository that publishes several packs under
separate tag series (such as `madetech/cribl-ocsf-mapping-jamf-protect-alerts`) may have another
pack's release as its latest, so give the tag for those. It prints
`installed <alias>: <OWNER>/<REPO>@<TAG> <asset> sha256:<hex>`.

**`remove <alias> [--pack <name>]`** - deletes the alias's entry from the pack's `crbl-packer.yml`
by text edit (comments and other entries kept; a `deps:` it cannot edit safely is refused with
what to do by hand). Removing the last entry leaves `deps: {}`, which a later `add` fills again.
Prints `removed <alias> from <pack>`. It does not look for `@<alias>/...` references; the next `check`
reports them as `unknown-alias`.

**`upgrade [<alias>] [--pack <name>]`** - moves each `url` dependency to the newest release in its
tag series, rewriting its URL and `sha256` as `add` does. With `--pack`, or inside a pack, only
that pack; otherwise every pack. With `<alias>`, only that dependency (packs without it are
skipped; it is an error if no pack in scope has it).

- A tag series is the tag minus its version: a version starts at the start of the tag or right
  after `-` or `_`, and the rightmost stable one wins, so `v1.0.0` is series `""`, `alerts-v0.6.1`
  is `alerts-`, and `pack2-v1.0.0` is `pack2-`.
- Only non-draft, non-pre-release releases are considered, and tags with a `-rc`/`-beta` style
  suffix are never picked, even if mis-flagged. A dependency pinned to `-rc` moves to the final
  release.
- The new asset name is the old one with the old version text replaced by the new; if no such asset
  exists, the release's only `.crbl`; otherwise it is an error naming the candidates and the
  command that pins one (`pin one with: crbl-packer add <alias> <OWNER>/<REPO>@<TAG> --pack <pack>
  --asset <name>`).
- Only the repository's first 100 releases are listed.
- Output per dependency: `upgraded <pack>/<alias>: <old-tag> -> <new-tag>`,
  `<pack>/<alias>: up to date (<tag>)`, or `note: <pack>/<alias> is not a GitHub release, skipped`.
  `path` dependencies are skipped silently.
- A failure prints `error: <pack>/<alias>: ...` to stderr, leaves that manifest alone, carries on
  with the rest, and makes the exit code 1. A pack without `crbl-packer.yml` is skipped; one whose
  manifest cannot be read or parsed gets `error: <pack>: ...` the same way.

`--pack` on `add` and `remove` defaults to the pack containing the current directory, else the
workspace's only pack; with several it fails with
`more than one pack; pass --pack <name> (one of: a, b, c)`. An unknown name fails with
`no pack named <name> in <packs-dir>/ (one of: ...)`.

The single-pack commands below (`build <SRC> -o <OUT>`, `check <SRC>`) still work and need no
workspace.

## Manifest

Put `crbl-packer.yml` at the root of the pack source:

```yaml
deps:
  common:
    path: ../common-pack      # directory or .crbl, relative to this file
```

A dependency can also be a remote `.crbl`, pinned by its sha256:

```yaml
deps:
  gh:
    url: https://github.com/madetech/cribl-ocsf-mapping-github/releases/download/v1.0.0/github-audit-ocsf-1.0.0.crbl
    sha256: <64 hex characters>
```

Each dependency has exactly one of `path` or `url`, and a `url` needs a `sha256`. The URL must be
`https` (`http` is accepted only for `localhost`, `127.0.0.1` and `::1`). `build` and `check`
download it, refuse bytes whose hash differs (`dep-checksum-mismatch`), and cache it by hash in
`$CRBL_PACKER_CACHE`, or by default `~/.cache/crbl-packer` (Linux) / `~/Library/Caches/crbl-packer`
(macOS), as `sha256/<hex>.crbl`. Once cached, a dependency needs no network; a cached file whose
hash is wrong is fetched again. A remote `.crbl` is vendored like a local one. To build with no
network at all, commit the `.crbl` to your repository and use `path:` instead.

`crbl-packer add` writes these entries for you (see [Workspaces](#workspaces) and [CLI](#cli)).

The file must be named `crbl-packer.yml`; a `crbl-packer.yaml` is a `manifest-invalid` error. A pack
without a manifest has no dependencies, so any `@alias/...` reference or `@include` in it is an
`unknown-alias` error.

Aliases are lowercase letters, digits, `-` and `_`; they must start and end with a letter or digit
(no leading or trailing `-`/`_`) and must not contain `__`. Everything from a dependency
is vendored with its names prefixed `<alias>__`, so `normalize` in `common` becomes
`common__normalize`. Dependencies may have their own manifests (nested prefixes).

## Referencing a dependency

**Chain** - in a parent pipeline:

```yaml
- id: chain
  conf:
    processor: "@common/normalize"
```

becomes `processor: common__normalize`. Only `@alias/...` values are touched.

**Inline** - the `@include` placeholder function:

```yaml
- id: "@include"
  filter: sourcetype=='fw'
  conf:
    from: common
    pipeline: normalize
```

is replaced in place by the functions of `common__normalize`. A placeholder filter other than
`true` (or absent) is evaluated once, by an Eval inserted first, into the internal field
`__crblpacker_inc_<host>__<n>` (`<host>` is the pipeline holding the placeholder, `<n>` its index),
and each spliced function's filter becomes `__e['<that field>'] && (<its own filter>)`. Ids and
aliases may contain `-`, so the Eval name is single-quoted and the field is read via `__e[...]`.
Vendoring prefixes these names with the alias (`__crblpacker_inc_<alias>__<host>__<n>`), so every
flag is unique across the pack. A disabled placeholder is dropped.

**Lookup** - in a parent Lookup function:

```yaml
- id: lookup
  conf:
    file: "@common/hosts.csv"
```

becomes `file: common__hosts.csv`, checked against the vendored lookups.

In `route.yml`, only the `@alias/pipeline` form works in a route's `pipeline` field; `@include`
is a function and cannot appear there. References to a dependency's vars, parsers, regexes or
schemas, and anything inside JS expressions, are not rewritten in v1.

## CLI

```
crbl-packer init [--packs <DIR>]
crbl-packer new <NAME>
crbl-packer build [--pack <NAME>] [--deny-warnings]
crbl-packer check [--pack <NAME>] [--deny-warnings]
crbl-packer add <ALIAS> <OWNER>/<REPO>[@<TAG>] [--pack <NAME>] [--asset <NAME>]
crbl-packer remove <ALIAS> [--pack <NAME>]
crbl-packer upgrade [<ALIAS>] [--pack <NAME>]
crbl-packer build <SRC> -o <OUT> [--out-dir <DIR>] [--deny-warnings]
crbl-packer check <SRC> [--deny-warnings]
```

The first seven are the [workspace](#workspaces) commands. `build <SRC> -o <OUT>` and
`check <SRC>` are the single-pack forms (`-o` is required with `<SRC>`). `install <ALIAS>
<OWNER>/<REPO>@<TAG> [--asset <NAME>] [<SRC>]` remains as a hidden alias, absent from `--help`;
it is `add` for the pack directory `<SRC>` (default `.`), with the tag required, and needs no
workspace.

- `build` writes `<OUT>` atomically and prints `wrote <OUT>`. `--out-dir` also writes the expanded
  pack tree into `<DIR>` (existing files there are left alone).
- `<OUT>` and `<DIR>` must not be inside `<SRC>` (the next build would pack them): such a path is
  refused with exit 1 before anything is built or written.
- Dot-entries at any depth in a pack source (`.git/`, `.github/`, `.gitignore`, `.DS_Store`, ...)
  are ignored.
- `check` validates and writes nothing.
- `add` and `install` pin a `.crbl` from a GitHub release as a `url` + `sha256` dependency `<ALIAS>` in
  `<SRC>/crbl-packer.yml` (`install`: `<SRC>` defaults to `.`; `add`: the selected pack), for example
  `crbl-packer add jamf madetech/cribl-ocsf-mapping-jamf-protect-alerts@alerts-v0.6.1`.
  `install` requires the tag; `add` defaults to the latest release. It uses the release's only `.crbl` asset, or the one named by `--asset`.
  The download is checked against every checksum the release publishes (the GitHub asset
  `digest`, a `<asset>.sha256` asset, a `SHA256SUMS` line) and refused on any mismatch; with none
  published it prints a note. The `.crbl` is checked, put in the cache, and the entry is added, or
  replaces the alias's entry (`upgrade` does this for a newer release). The manifest is edited as text, so comments
  and other entries are kept; a `deps:` it cannot edit safely (flow style, quoted keys) is refused
  with the entry to add by hand. `GITHUB_TOKEN`, if set, is sent to the GitHub API only (it raises
  the rate limit); `CRBL_PACKER_GITHUB_API` overrides the API base URL. Any failure prints
  `error: ...`, exits 1 and leaves the manifest untouched. Private repositories are not supported.
- Diagnostics go to stderr, one per line, sorted. Exit 0 on success; exit 1 on any error, on an IO
  error, or on a warning with `--deny-warnings`; exit 2 on bad usage. Nothing is written unless the
  exit code is 0, and an existing `<OUT>` is left untouched on failure. The `.crbl` is written last, so a failed `--out-dir` write leaves no new `<OUT>`, though `<DIR>` may be partially written.

## Diagnostic codes

| Code | Severity | Meaning |
|---|---|---|
| `manifest-invalid` | error | `crbl-packer.yml` has unknown keys or the wrong shape, or the manifest is misnamed `crbl-packer.yaml` (a YAML parse failure is `yaml-invalid`) |
| `invalid-alias` | error | alias breaks the naming rules |
| `dep-not-found` | error | dependency path does not exist |
| `dep-invalid` | error | dependency is not a readable pack dir or `.crbl` |
| `dep-fetch-failed` | error | a `url` dependency could not be downloaded or cached |
| `dep-checksum-mismatch` | error | a downloaded `url` dependency does not match its `sha256` |
| `dep-cycle` | error | dependencies form a cycle |
| `unknown-alias` | error | `@alias/...` names an alias not in the manifest |
| `unknown-pipeline` | error | referenced pipeline does not exist in the dependency |
| `unknown-lookup` | error | referenced lookup does not exist in the dependency |
| `malformed-ref` | error | reference or `@include` config is malformed |
| `collision` | error | a vendored name collides with an existing name |
| `include-final` | error | an `@include` placeholder has `final: true` |
| `leftover-ref` | error | an unresolved `@` reference or `@include` was left in the output |
| `yaml-invalid` | error | a YAML file failed to parse |
| `unrewritten-name` | warning | a vendored name appears in a string that was not rewritten |
| `unknown-dep-file` | warning | a dependency file of an unknown kind was not copied |
| `pack-name-mismatch` | warning | a workspace pack's `package.json` `name` differs from its directory name |

Diagnostics print as `error[code] file: message` or `warning[code] file: message`.

## Development

```
cargo test                                     # unit, build, CLI and golden tests (no Docker)
UPDATE_GOLDEN=1 cargo test --test golden       # regenerate golden outputs, then review the diff
cargo test --features e2e --test e2e -- --nocapture   # end-to-end against a real Cribl (needs Docker)
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --check
```

**Golden tests** (`tests/golden.rs`) build every case in `tests/fixtures/cases/<case>/src` and
compare the result with `expected/tree/` (the expanded pack) and `expected/diagnostics.txt`.
`expected/` is fully generated: `UPDATE_GOLDEN=1` deletes and rewrites it. They also check the
`.crbl` is byte-reproducible. Each case's `package.json` `name` must equal its
directory name, because the e2e harness uses it as the Cribl pack id.

**End-to-end tests** (`tests/e2e.rs`, behind the `e2e` feature) start the Cribl image pinned in
`tests/e2e/CRIBL_IMAGE` with testcontainers, so Docker must be running. One sequential test:

- for each case with an `e2e/` directory (`parent-chain`, `parent-inline`, `nested`,
  `final-chain`, `final-inline`), builds the pack, imports it, routes an HTTP source through `pack:<case>` to a webhook served by the test,
  sends `e2e/input.ndjson` and compares what arrives with `e2e/expected.ndjson`. The comparison
  ignores event order, Cribl's volatile fields (`_time`, `cribl*`, `__*`, `host`, `_raw`) and any
  extra keys listed in `e2e/ignore.txt`. It also checks that no `__crblpacker*` field leaks out;
- checks that each chain/inline pair (`parent-chain`/`parent-inline`, `final-chain`/`final-inline`)
  has byte-identical `input.ndjson` and `expected.ndjson` and produces identical output
  (`@include` is equivalent to Chain). The `final` pair covers a placeholder filter on a field the
  target pipeline changes, and a filtered `final: true` function inside the target;
- imports every other case whose golden output is a tree, to check Cribl accepts it.

Failures are collected per scenario and reported together at the end. The container is removed
when the test finishes, including when it fails or panics; if the process is killed outright
(e.g. SIGKILL), cleanup relies on the testcontainers reaper. A run takes about a minute and a
half once the image is pulled. CI runs the e2e job after the main test job.

The format assumptions the tool relies on, and the REST calls the harness makes, are in
`docs/cribl-format-notes.md`.
