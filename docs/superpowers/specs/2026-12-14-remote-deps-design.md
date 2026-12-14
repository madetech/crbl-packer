# Remote dependencies (`url` + `sha256`) and `crbl-packer install` — design

Date: 2026-12-14
Status: approved 2026-12-14

## Intent

Proprietary packs that get loaded into production Cribl need to attach open-source OCSF mapping
packs to specific pipelines (with `@alias/pipeline` Chain references or `@include`). The OCSF packs
live in their own public GitHub repos and publish `.crbl` files as release assets, for example:

- `madetech/cribl-ocsf-mapping-github`, tag `v1.0.0`: `github-audit-ocsf-1.0.0.crbl` + `SHA256SUMS`
- `madetech/cribl-ocsf-mapping-jamf-protect-alerts`, tag `alerts-v0.6.1`:
  `cc-jamf-protect-alerts-ocsf-0.6.1.crbl` + `cc-jamf-protect-alerts-ocsf-0.6.1.crbl.sha256`
  (this repo holds several packs; each has its own tag series and asset)

Today a dependency is a local path only (v1 non-goal: "fetching dependencies from git, HTTP or a
registry"). Downloading the release `.crbl` and pointing `path:` at it already works: a probe pack
with `@gh/github_audit_ocsf` in `route.yml` and a Chain to `@jamf/jamf_common_select_records`
built cleanly, with vars and their `C.vars.*` uses and lookups correctly namespaced. What is
missing is a reproducible way to reference those released packs from a pack source without a
manual download step.

## Goals

- A manifest dependency can be a remote `.crbl` given by `url`, pinned by `sha256`.
- `build` and `check` fetch remote deps, verify the hash, and cache them by hash, so later builds
  need no network.
- A production build is guaranteed to use exactly the bytes that were pinned.
- A `crbl-packer install` command turns GitHub shorthand (`owner/repo@tag`) into a `url` + `sha256`
  manifest entry, so nobody has to type URLs or compute hashes by hand.

## Non-goals

- Private GitHub repos / authenticated downloads. Their assets need a token on every fetch, which a
  plain `url:` entry cannot carry. (`GITHUB_TOKEN` is used only for API lookups during `install`.)
- Git source dependencies (cloning a repo and building from source).
- Version ranges, "latest", lockfiles, or an upgrade/outdated command beyond re-running `install`.
- Remote *source directories*. A `url` dep is always a `.crbl`.
- A GitHub-specific manifest form. The manifest only knows `path` and `url`.

## Anti-goals (failure even if it works)

- Building with bytes that do not match the pinned `sha256`, from the network or the cache.
- A build that silently goes to the network when the pinned file is already cached.
- `install` mangling a hand-written `crbl-packer.yml` (losing comments, reordering other deps).
- Non-reproducible output: the same manifest + same pinned bytes must give a byte-identical `.crbl`.

## Constraints

- Rust, existing crate layout (`src/manifest.rs`, `src/build.rs`, `src/main.rs`, `src/diag.rs`).
- `ureq` 3 (rustls) is already a dev-dependency and `tiny_http` is available for test servers.
  Promote `ureq` to a normal dependency with TLS enabled, and add `sha2` (or equivalent) for
  hashing. TLS trusts the OS certificate store (ureq's platform-verifier / native roots), so builds
  work behind TLS-intercepting corporate proxies. *(design author's call)*
- Existing behaviour of `path` deps is unchanged.
- No network in the default `cargo test` run beyond loopback (`tiny_http`).

## Approaches considered

1. **`url` + `sha256` deps in the manifest (chosen)**: generic HTTPS, hash-pinned, cached by
   content. Works with any host; no auth for public assets. Cost: an HTTP client in the tool, and a
   hash to update when bumping.
2. **GitHub shorthand in the manifest** (`github:`, `tag:`, `asset:`, `sha256:`). Less typing,
   but ties the manifest to GitHub's URL scheme and needs API calls at build time. Chosen instead as
   a *CLI convenience* (`install`) that writes approach 1 entries.
3. **No tool change: commit `.crbl` files to the private repo and use `path:`.** Zero code, but
   manual upgrades and binaries in git. Remains possible; documented as the offline alternative.

Picked: 1, with an `install` command providing 2's ergonomics.

## Design

### Manifest

```yaml
deps:
  gh:
    url: https://github.com/madetech/cribl-ocsf-mapping-github/releases/download/v1.0.0/github-audit-ocsf-1.0.0.crbl
    sha256: 3f9a…   # 64 lowercase hex chars
  shared:
    path: ../shared
```

- Each dep has exactly one of `path` or `url`. Both, or neither, is `manifest-invalid`.
- `url` requires `sha256`; `sha256` without `url` is `manifest-invalid`.
- `sha256` must be 64 hex characters; it is compared case-insensitively and normalised to
  lowercase.
- The URL scheme must be `https`. `http` is accepted only when the host is a loopback address
  (`127.0.0.1`, `::1`, `localhost`), for tests. Anything else is `manifest-invalid`.
- `DepSpec` gains a source enum: `Path(PathBuf)` or `Url { url, sha256 }`.

### Fetching and the cache (`build` / `check`)

- Cache directory: `$CRBL_PACKER_CACHE` if set, else the platform cache dir +
  `crbl-packer` (`~/.cache/crbl-packer` on Linux, `~/Library/Caches/crbl-packer` on macOS).
  Files are stored as `<cache>/sha256/<hex>.crbl`.
- To resolve a `url` dep:
  1. If `<hex>.crbl` exists, read it and verify its hash. On a match, use it (no network). On a
     mismatch, delete it and continue as if it were missing.
  2. Otherwise download `url` (following redirects: GitHub release URLs redirect to a CDN), hash
     the bytes, and compare with `sha256`.
  3. On a match, write to a temp file in the cache dir and rename into place (atomic; safe when two
     builds race). Then load it like any `.crbl` dep (`PackTree::load`).
- A fetched dep goes through the same vendoring as a local `.crbl` dep. It is never treated as a
  source dir, so a `crbl-packer.yml` inside it is not followed.
- Dep resolution happens inside `build_inner`, where `path` deps are loaded now, so remote deps of
  nested local source deps also work.
- Errors (one diagnostic each; the build continues to report other deps, then fails):
  - `dep-fetch-failed` (error): network error, non-2xx status, or a cache write failure. The message
    includes the alias, URL and the underlying reason.
  - `dep-checksum-mismatch` (error): downloaded bytes do not match `sha256`. The message gives the
    expected and actual hashes. Nothing is cached.
- Downloads use a timeout (builder's call; about 60s total is suggested) and a generic
  `User-Agent: crbl-packer/<version>`.

### `crbl-packer install`

```
crbl-packer install <ALIAS> <OWNER>/<REPO>@<TAG> [--asset <NAME>] [<SRC>]
```

- `<SRC>` defaults to `.`. It is the pack source dir whose `crbl-packer.yml` is edited.
- `<ALIAS>` must pass `valid_alias`.
- `<TAG>` is required (no "latest").
- Steps:
  1. `GET {api}/repos/{owner}/{repo}/releases/tags/{tag}`. `{api}` is `https://api.github.com`,
     overridable with the `CRBL_PACKER_GITHUB_API` env var (for tests). Sends
     `Authorization: Bearer $GITHUB_TOKEN` when that env var is set.
  2. Choose the asset: `--asset` if given (must match an asset name exactly), else the only asset
     ending in `.crbl`. Zero or several `.crbl` assets without `--asset` is an error that lists
     the `.crbl` asset names.
  3. Download the asset's `browser_download_url` and compute its sha256.
  4. Cross-check against a published checksum when present: `<asset>.sha256` asset, or a
     `SHA256SUMS` asset containing a line for `<asset>` (`<hex>  <name>` / `<hex> *<name>`; a
     `.sha256` file may also be a bare hex string). A mismatch is an error and nothing is written.
     The API's per-asset `digest` field (`sha256:<hex>`), when present, is a third source; every
     source present must agree. A `SHA256SUMS` with no line for `<asset>` counts as absent.
     No published checksum at all: proceed and print a note saying so. *(digest + missing-line
     handling: design author's call.)*
  5. Verify the bytes load as a valid `.crbl` (`PackTree::load` from the bytes / temp file).
  6. Put the file in the cache (same layout as above), so the next `build` is offline.
  7. Write the entry into `<SRC>/crbl-packer.yml` (see below), then print
     `installed <alias>: <owner>/<repo>@<tag> <asset> sha256:<hex>`.
- Errors print `error: <message>` and exit 1 (same as other IO-level failures in `main.rs`), and
  leave the manifest untouched. Bad usage exits 2 (clap).

### Editing `crbl-packer.yml`

The file is edited as text so comments and the layout of other entries survive:

- No manifest: create it with
  ```yaml
  deps:
    <alias>:
      url: <url>
      sha256: <hex>
  ```
- Manifest with a block-style `deps:` mapping:
  - alias already present (as `path` or `url`): replace that alias's whole block (its key line plus
    the more-indented lines under it) with the new entry. This is how upgrades work. If it was a
    `path` dep, print a note that it was replaced.
  - alias absent: append the entry at the end of the `deps:` mapping, using the indentation of the
    existing entries (2 spaces if `deps:` is empty).
- Manifest without `deps:`: append a `deps:` section.
- An existing manifest that `parse_manifest` already rejects, or a misnamed `crbl-packer.yaml`:
  refuse and say why (fix the manifest first). `deps: {}` counts as flow style.
- Comment lines after the last entry of `deps:` stay where they are; the new entry goes after the
  last entry line, before them. *(design author's call)*
- Anything the text editor cannot handle safely (flow style such as `deps: {gh: {...}}`, anchors,
  the alias written as a quoted key, and so on): error asking the user to add the entry by hand,
  and print the entry to add.
- After editing, re-parse the new text with `parse_manifest`. It must succeed and contain the
  alias with the new url/sha256, and every other dep must be unchanged. Otherwise do not write, and
  report an error. Write atomically (temp file + rename).

### Documentation

- README: the `url`/`sha256` dep form, the cache and `CRBL_PACKER_CACHE`, the `install` command and
  its flags/env vars, the two new diagnostic codes, and the "commit the `.crbl` and use `path:`"
  offline alternative.
- The v1 design's non-goal line about fetching gets a pointer to this design.

## Testing

- Manifest unit tests: `path` vs `url` exclusivity, `sha256` required and format checked, scheme
  rules (https ok, loopback http ok, remote http rejected).
- Fetch/cache tests against a `tiny_http` server on loopback, with `CRBL_PACKER_CACHE` set to a
  temp dir: first build downloads, a second build with the server stopped succeeds from the cache,
  a hash mismatch is `dep-checksum-mismatch` and caches nothing, a 404 is `dep-fetch-failed`,
  a corrupted cache file is re-fetched, and the output is byte-identical to a `path:` dep on the
  same `.crbl`.
- `install` tests against a `tiny_http` server standing in for both the GitHub API
  (`CRBL_PACKER_GITHUB_API`) and the asset host: single asset, `--asset` choice, ambiguous assets,
  missing tag, checksum cross-check pass/fail via `SHA256SUMS` and via `<asset>.sha256`, no
  checksum asset, new manifest, append, replace (upgrade, and path→url), comments preserved,
  flow-style refused, and the manifest untouched on every failure.
- Tests that need `CRBL_PACKER_CACHE` / `CRBL_PACKER_GITHUB_API` either run the CLI with the var
  set via `assert_cmd`'s `.env()`, or call library functions that take the cache dir / API base as
  parameters. No test mutates the process environment (`set_var` is `unsafe` in edition 2024 and
  races in parallel tests).
- No test touches the real internet. A manual smoke test against the two real repos is listed in
  the plan as a final check, not as an automated test.

## Left to the builder

- Exact module split (suggested: `src/fetch.rs` for cache + download, `src/install.rs` for the
  GitHub API + manifest editing).
- The crate used for the platform cache dir (`dirs`, or a small hand-rolled lookup).
- HTTP timeouts, and whether to honour `HTTPS_PROXY` (ureq's own env-proxy support is fine).
- Wording of messages, within the formats above.
