# Workspaces Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** uv/poetry-style workspace commands — `init`, `new`, `add`, `remove`, `upgrade`, and
argument-less `build`/`check` writing `dist/<pack>.crbl` — on top of the existing single-pack engine.

**Architecture:** A new `workspace` module finds the root (`crbl-packer.yml` with a `workspace:`
key), lists member packs, selects one, and runs `build_pack_with` per member with all-or-nothing
writes to `dist/`. `install`'s release-pinning core is extracted so `add`/`upgrade` share it; a
new `upgrade` module holds tag-series logic. The engine (`build.rs`, `vendor.rs`, ...) is untouched.

**Tech Stack:** Rust 2024, clap derive, serde_yaml_ng, ureq 3, tempfile, assert_cmd, tiny_http stub.

**Spec:** `docs/superpowers/specs/2026-12-14-workspace-design.md`

## Global Constraints

- Only one configurable thing: `workspace.packs` (default `packs`), relative, no `..`, not absolute.
- Output is always `<root>/dist/<member-dir-name>.crbl`.
- Root file: only top-level key `workspace:`; `workspace:` has only `packs`; `workspace:` null or `{}` = default.
- Per-pack `crbl-packer.yml` format unchanged; `workspace:` in it stays `manifest-invalid` (already true: `deny_unknown_fields`).
- Existing `build <SRC> -o <OUT>`, `check <SRC>`, `install` behave exactly as today; `install` hidden from `--help`.
- Errors print `error: ...`, exit 1; clap usage errors exit 2; nothing written on failure.
- New warning code `pack-name-mismatch`.
- Manifest writes are atomic and keep permissions (existing `install` behaviour).
- `cargo fmt --check` and `cargo clippy --all-targets --all-features -- -D warnings` clean after every task.

## Review Focus

1. Configured packs dir missing (`packs: src` but `src/` deleted) → `error: packs directory src/ not found`, exit 1, not an empty build that wipes `dist/`. (Task 1 test.)
2. Stale cleanup only ever removes `*.crbl` files directly in `dist/`; never subdirectories or other files; never on a failed build or a `--pack` build. (Task 3 tests.)
3. `remove` on the last entry, on CRLF text, and with comments between entries keeps everything else byte-for-byte. (Task 5 tests.)
4. `upgrade` of a dependency whose tag has no version (e.g. `latest`, `t`) → `note: <pack>/<alias>: tag <t> has no version, skipped`, exit 0, manifest untouched. (Task 6 test.)
5. Commands run from a nested subdirectory of a member (`src/a/default/pipelines`) or from `dist/` find the root; nested-in-member selects that member. (Task 1 test.)

---

### Task 1: Workspace discovery and selection

**Files:**
- Create: `src/workspace.rs`
- Modify: `src/lib.rs` (add `pub mod workspace;`)
- Test: `tests/workspace.rs`

**Interfaces:**
- Produces:
  - `pub const DEFAULT_PACKS: &str = "packs";` `pub const DIST: &str = "dist";`
  - `pub struct Workspace { pub root: PathBuf, pub packs_rel: String }` with `fn packs_dir(&self) -> PathBuf`, `fn dist_dir(&self) -> PathBuf`
  - `pub struct Member { pub name: String, pub dir: PathBuf }`
  - `pub fn parse_root(text: &str) -> Result<Option<String>, String>` — `Ok(None)`: not a workspace file (no `workspace:` key); `Ok(Some(packs_rel))`; `Err` for wrong shape / bad path.
  - `pub fn find(start: &Path) -> anyhow::Result<Workspace>` — walks up; error text `no crbl-packer workspace here (run crbl-packer init)`.
  - `impl Workspace { pub fn members(&self) -> anyhow::Result<Vec<Member>>; pub fn select(&self, explicit: Option<&str>, cwd: &Path, single_fallback: bool) -> anyhow::Result<Option<Member>> }` — `Ok(None)` means "no selection: whole workspace" (only possible when `single_fallback` is false).

- [ ] **Step 1: Write failing tests** in `tests/workspace.rs` (temp dirs; helper `pack(dir, name)` writes `package.json` `{"name":"<name>"}`):
  - `parse_root_default`: `parse_root("workspace: {}\n")` and `parse_root("workspace:\n")` → `Ok(Some("packs"))`.
  - `parse_root_custom`: `"workspace:\n  packs: src\n"` → `Ok(Some("src"))`.
  - `parse_root_not_workspace`: `"deps: {}\n"` → `Ok(None)`.
  - `parse_root_rejects`: extra top-level key, unknown key under `workspace`, `packs: /abs`, `packs: ../x`, `packs: ""` → each `Err`.
  - `find_walks_up_past_pack_manifests`: root with `workspace:\n  packs: src\n`, member `src/a` with its own `crbl-packer.yml` (`deps: {}`), start at `src/a/default/pipelines` → root and `packs_rel == "src"`.
  - `find_from_dist`: start in `<root>/dist` → found.
  - `find_none`: temp dir with no root file → error containing `run crbl-packer init`.
  - `members_sorted_and_filtered`: `src/b`, `src/a` packs, `src/notes/` (no package.json), `src/.hidden/package.json` → names `["a","b"]`.
  - `members_missing_packs_dir`: root says `packs: src`, no `src/` → error `packs directory src/ not found`.
  - `select_explicit`, `select_unknown` (error lists names: `no pack named zz in src/ (one of: a, b)`), `select_from_cwd_nested` (cwd `src/a/default` → `a`), `select_root_whole` (`single_fallback=false` at root → `None`), `select_single_fallback` (one member, at root, `true` → that member), `select_ambiguous` (two members, root, `true` → `more than one pack; pass --pack <name> (one of: a, b)`).

- [ ] **Step 2: Run** `cargo test --test workspace` — Expected: FAIL, `workspace` module not found.

- [ ] **Step 3: Implement `src/workspace.rs`.** Parse the root file with `serde_yaml_ng` into a `deny_unknown_fields` struct (`workspace: Option<RawWs>` where the key's presence is detected from the YAML mapping first, since `workspace:` with null value must still count). Compare canonicalised paths for `select` from cwd. Member = immediate subdir with `package.json`, skip names starting with `.`.

- [ ] **Step 4: Run** `cargo test --test workspace` — Expected: PASS. Then `cargo test`, clippy, fmt — all green.

- [ ] **Step 5: Commit** `feat: workspace root discovery and member selection`

### Task 2: `init`

**Files:**
- Modify: `src/workspace.rs` (add `init`), `src/main.rs` (`Init` command)
- Test: `tests/workspace_cli.rs` (new; CLI tests via `assert_cmd`, `current_dir` set to temp root)

**Interfaces:**
- Consumes: Task 1 `parse_root`, member rule.
- Produces: `pub fn init(root: &Path, packs: Option<&str>) -> anyhow::Result<Vec<String>>` (lines to print).

- [ ] **Step 1: Write failing CLI tests:**
  - `init_adopts_src`: `src/a`, `src/b` packs → exit 0; root `crbl-packer.yml` == `"workspace:\n  packs: src\n"`; `.gitignore` gains `dist/`; stdout `initialised workspace (packs: src, 2 packs: a, b)`; files under `src/` unchanged (compare a recursive listing + bytes before/after).
  - `init_default_packs_dir_exists`: `packs/a` → file `"workspace: {}\n"`.
  - `init_empty_repo_creates_packs`: nothing → `packs/` created, `workspace: {}`, stdout says `0 packs`.
  - `init_ambiguous`: `src/a` and `more/b` → exit 1, stderr `several directories hold packs (more, src); pass --packs <dir>`; nothing written.
  - `init_packs_flag`: same tree, `--packs more` → root file records `more`.
  - `init_packs_flag_missing_dir`: `--packs nope` → exit 1.
  - `init_twice`: second run → stdout `already initialised (packs: src)`, exit 0, files unchanged.
  - `init_in_pack_dir`: cwd has `crbl-packer.yml` with `deps: {}` → exit 1, stderr mentions it is a pack manifest.
  - `init_gitignore_variants`: existing `.gitignore` with `/dist` → unchanged; with other lines and no trailing newline → `dist/` appended on its own line.
  - `init_ignores_dist_and_dot_dirs`: `dist/x/package.json`, `.git/y/package.json`, `src/a` → picks `src`.

- [ ] **Step 2: Run** `cargo test --test workspace_cli init_` — Expected: FAIL (unknown subcommand `init`).

- [ ] **Step 3: Implement** `workspace::init` per spec "init" steps 1–5 and the `Init { #[arg(long)] packs: Option<String> }` subcommand (root = current dir).

- [ ] **Step 4: Run** the tests — Expected: PASS; full `cargo test`, clippy, fmt green.

- [ ] **Step 5: Commit** `feat: init adopts an existing repository as a workspace`

### Task 3: Workspace `build` and `check`

**Files:**
- Modify: `src/workspace.rs` (add `build_members`, `write_dist`), `src/diag.rs` (`Code::PackNameMismatch` → `"pack-name-mismatch"`, warning), `src/main.rs` (optional `SRC`)
- Test: `tests/workspace_cli.rs`, existing `tests/cli.rs` must stay green

**Interfaces:**
- Consumes: Task 1 `find`, `members`, `select`; `build_pack_with(&Path, &BuildOptions) -> BuildResult`.
- Produces:
  - `pub struct Built { pub member: Member, pub result: BuildResult }`
  - `pub fn build_members(ws: &Workspace, members: &[Member], opts: &BuildOptions) -> (Vec<Built>, Diagnostics)` — the returned `Diagnostics` hold every member's diags with `file` rewritten to `<packs_rel>/<name>/<file>` (or `<packs_rel>/<name>` when `None`), plus `pack-name-mismatch` when `package.json` `name` ≠ dir name (`file` = `<packs_rel>/<name>/package.json`, message `package.json name '<n>' differs from directory name '<dir>'`).
  - `pub fn write_dist(ws: &Workspace, built: &[Built], prune: bool) -> anyhow::Result<Vec<String>>` — writes every `.crbl` to a temp file in `dist/` first, then renames all; with `prune`, removes other `*.crbl` regular files directly in `dist/`. Returns `wrote dist/<name>.crbl` lines.
- CLI: `build [SRC] [-o OUT] [--out-dir DIR] [--pack NAME] [--deny-warnings]` with clap rules `SRC requires -o`, `-o requires SRC`, `--out-dir requires SRC`, `--pack conflicts_with SRC`; `check [SRC] [--pack NAME] [--deny-warnings]` with `--pack conflicts_with SRC`.

- [ ] **Step 1: Write failing CLI tests** (workspace with `packs: src`, members built from `tests/fixtures/packs/leaf-basic` copies; a failing member uses a route `pipeline: "@nope/x"`):
  - `build_all_writes_dist`: two members → `dist/a.crbl`, `dist/b.crbl` exist; stdout lines `wrote dist/a.crbl`, `wrote dist/b.crbl`; each `.crbl` equals `crbl-packer build src/<m> -o x` output bytes.
  - `build_from_inside_member_builds_all`: cwd `src/a/default` → both written.
  - `build_pack_flag_builds_one`: `--pack a` → only `dist/a.crbl`.
  - `build_error_leaves_dist_untouched`: pre-existing `dist/a.crbl` with bytes `old`, member `b` broken → exit 1; stderr has `error[unknown-alias] src/b/default/pipelines/route.yml:`; `dist/a.crbl` still `old`; no `dist/b.crbl`; no temp files left in `dist/`.
  - `build_prunes_stale_crbl_only`: `dist/gone.crbl`, `dist/notes.txt`, `dist/sub/x.crbl` → after build `gone.crbl` removed, others kept.
  - `build_pack_flag_no_prune`: `dist/gone.crbl` kept after `--pack a`.
  - `build_zero_members`: stdout `no packs in src/`, exit 0, stale `dist/gone.crbl` removed.
  - `build_name_mismatch_warns`: member dir `a` with `package.json` name `alpha` → stderr `warning[pack-name-mismatch] src/a/package.json:`, exit 0; with `--deny-warnings` → exit 1, nothing written.
  - `check_all_writes_nothing`: no `dist/` created; broken member → exit 1.
  - `build_outside_workspace`: temp dir with no root → exit 1, `run crbl-packer init`.
  - `usage_errors`: `build src/a` (no `-o`) → exit 2; `build -o x` → exit 2; `build src/a -o x --pack a` → exit 2.

- [ ] **Step 2: Run** `cargo test --test workspace_cli build_ check_ usage_` — Expected: FAIL.

- [ ] **Step 3: Implement** `build_members`, `write_dist`, the diag code, and the CLI branching (no `SRC` → workspace path; `select(pack, cwd, false)`; `None` → all members and `prune = true`). Cache dir from `default_cache_dir()` as today.

- [ ] **Step 4: Run** the new tests, then `cargo test` (includes `tests/cli.rs` single-pack regressions), clippy, fmt — Expected: all PASS.

- [ ] **Step 5: Commit** `feat: build and check every workspace pack into dist/`

### Task 4: `new`

**Files:**
- Modify: `src/workspace.rs` (`scaffold`, `new_pack`), `src/main.rs` (`New`)
- Create: `tests/fixtures/cases/scaffold/src/{package.json,default/pipelines/route.yml}` and its golden `expected/` (via `UPDATE_GOLDEN=1 cargo test --test golden`) so the e2e suite import-tests the scaffold in CI
- Test: `tests/workspace_cli.rs`, `tests/workspace.rs`

**Interfaces:**
- Produces: `pub fn scaffold(name: &str) -> Vec<(&'static str, String)>` (relative path, contents) and `pub fn new_pack(ws: &Workspace, name: &str) -> anyhow::Result<String>`.
- Scaffold contents: `package.json` = `{"name": "<name>", "version": "0.1.0", "displayName": "<name>", "description": ""}` + newline; `default/pipelines/route.yml` = `id: default\nroutes: []\n`.

- [ ] **Step 1: Write failing tests:**
  - `new_creates_pack`: `new fw` in a `packs: src` workspace → `src/fw/package.json` and route file as above; stdout `created src/fw`; then `crbl-packer check` exits 0.
  - `new_rejects_bad_name` (`Fw`, `a__b`, `-a`) → exit 1 `invalid pack name`.
  - `new_rejects_existing` → exit 1, existing dir untouched.
  - `scaffold_matches_e2e_case` (in `tests/workspace.rs`): `scaffold("scaffold")` files equal `tests/fixtures/cases/scaffold/src/*` byte-for-byte.

- [ ] **Step 2: Run** — Expected: FAIL.

- [ ] **Step 3: Implement** `scaffold`/`new_pack` (name validated with `manifest::valid_alias`; create the packs dir if missing), the `New { name }` subcommand, and the fixture case; regenerate golden for `scaffold` only and review the diff.

- [ ] **Step 4: Run** `cargo test` — Expected: PASS. (The e2e import of the scaffold runs in CI's `e2e` job; Docker is not available locally.)

- [ ] **Step 5: Commit** `feat: new scaffolds an empty pack`

### Task 5: `add` and `remove`

**Files:**
- Modify: `src/install.rs` (extract core), `src/github.rs` (tag on `Release`, latest, optional-tag parse), `src/manifest_edit.rs` (`remove_dep`), `src/main.rs` (`Add`, `Remove`, hide `Install`)
- Test: `tests/install.rs` (stays green), `tests/workspace_cli.rs`, unit tests in `src/manifest_edit.rs`

**Interfaces:**
- Consumes: Task 1 `find`/`select(.., true)`.
- Produces:
  - `github::Release` gains `pub tag: String` (from `tag_name`), `pub draft: bool`, `pub prerelease: bool` (serde default false).
  - `pub fn parse_repo_spec(s: &str) -> Result<(String, String, Option<String>), String>` — `OWNER/REPO[@TAG]`; `parse_repo_ref` delegates and requires the tag.
  - `pub fn fetch_latest_release(agent, api: &str, owner: &str, repo: &str, token: Option<&str>) -> Result<Release, String>` — `GET {api}/repos/{o}/{r}/releases/latest`; 404 → `no releases in <o>/<r>`; same 403/429 hint as `fetch_release`.
  - `install::pin_release(ctx: &PinCtx, src: &Path, alias: &str, repo: &RepoRef, release: &Release, asset: Option<&str>) -> anyhow::Result<Vec<String>>` where `pub struct PinCtx { pub agent: ureq::Agent, pub cache_dir: Option<PathBuf> }` — everything `install` does after fetching the release (download, cross-check, validate, cache, upsert, atomic write). `install()` becomes: validate → `fetch_release` → `pin_release`.
  - `pub(crate) fn write_manifest(dir: &Path, text: &str) -> anyhow::Result<()>` in `install.rs` — the existing atomic, permission-keeping write.
  - `manifest_edit::remove_dep(text: &str, alias: &str) -> Result<String, String>` — removes the alias's key line and its more-indented child lines (and comment/blank lines strictly inside the entry); last entry → `deps:` line becomes `deps: {}`; keeps CRLF; same refusals as `upsert_url_dep`; unknown alias → `Err("no dependency named <alias>")`; re-parses result.

- [ ] **Step 1: Write failing tests:**
  - unit `remove_dep`: middle entry; first entry with a comment above the next entry kept; last remaining entry → `deps: {}`; CRLF preserved; unknown alias error; flow-style refused.
  - CLI `add_with_tag_in_member`: workspace, cwd `src/a`, stub release → `src/a/crbl-packer.yml` gets the entry; stdout `installed gh: o/r@v1.0.0 ...`.
  - `add_latest`: no tag → stub `/repos/o/r/releases/latest` (tag `v2.0.0`) used; stdout names `o/r@v2.0.0`.
  - `add_latest_none`: latest 404 → exit 1 `no releases in o/r`.
  - `add_single_member_fallback` at root with one member; `add_ambiguous` at root with two → exit 1 listing names; `add --pack b` at root → edits `src/b`.
  - `remove_entry`: removes; stdout `removed gh from a`; `remove_unknown` → exit 1; `remove_no_manifest` → exit 1.
  - `install_hidden`: `crbl-packer --help` stdout does not contain `install`; `crbl-packer install ...` still works (existing `tests/install.rs` all pass).

- [ ] **Step 2: Run** — Expected: FAIL.

- [ ] **Step 3: Implement** the extraction, GitHub additions, `remove_dep`, and `Add { alias, repo, #[arg(long)] pack, #[arg(long)] asset }`, `Remove { alias, #[arg(long)] pack }`, `#[command(hide = true)]` on `Install`.

- [ ] **Step 4: Run** `cargo test` — Expected: PASS (including all 20 existing `tests/install.rs`).

- [ ] **Step 5: Commit** `feat: add and remove dependencies by pack`

### Task 6: `upgrade`

**Files:**
- Create: `src/upgrade.rs` (+ `pub mod upgrade;` in `lib.rs`)
- Modify: `src/github.rs` (`list_releases`, `parse_release_list`), `src/main.rs` (`Upgrade`)
- Test: unit tests in `src/upgrade.rs`, `tests/workspace_cli.rs`

**Interfaces:**
- Consumes: Task 5 `pin_release`, `PinCtx`, `Release{tag,draft,prerelease}`; Task 1 selection; `manifest::parse_manifest` for listing deps.
- Produces:
  - `pub struct TagVersion { pub prefix: String, pub nums: Vec<u64>, pub pre: Option<String>, pub text: String }` (`text` = the dotted numeric part, e.g. `0.6.1`).
  - `pub fn split_tag(tag: &str) -> Option<TagVersion>` — trailing `v?<digits>(.<digits>)*(-<pre>)?`; the optional `v` belongs to the version, and the prefix is what precedes it: `alerts-v0.6.1` → prefix `alerts-`, `v1.0.0` → `""`, `1.2` → `""`.
  - `pub fn newest_in_series<'a>(current: &TagVersion, releases: &'a [Release]) -> Option<&'a Release>` — non-draft, non-prerelease, same prefix, `pre == None`, strictly greater than `current` (numeric compare with missing components as 0; equal numbers: no-suffix > suffix).
  - `pub fn next_asset_name(old_asset: &str, old: &TagVersion, new: &TagVersion) -> Option<String>` — replaces the single occurrence of `old.text` in `old_asset` with `new.text`.
  - `pub fn parse_release_url(url: &str) -> Option<(RepoRef, String)>` — path `/<o>/<r>/releases/download/<tag>/<asset>` on host `github.com` (https) or a loopback host (http/https; the test seam, same rule as `manifest::url_allowed`).
  - `github::list_releases(agent, api, owner, repo, token) -> Result<Vec<Release>, String>` — `GET {api}/repos/{o}/{r}/releases?per_page=100`.
  - `pub fn upgrade(ctx: &PinCtx, api: &str, token: Option<&str>, packs: &[Member], alias: Option<&str>) -> (Vec<String>, bool /*any error*/)` — lines per spec (`upgraded <pack>/<alias>: <old> -> <new>`, `<pack>/<alias>: up to date (<tag>)`, `note: <pack>/<alias> is not a GitHub release, skipped`, `note: <pack>/<alias>: tag <t> has no version, skipped`, `error: <pack>/<alias>: ...`); unknown alias in every pack → single error line `no pack has a dependency named <alias>`.

- [ ] **Step 1: Write failing tests:**
  - unit `split_tag`: `v1.0.0`→(`""`,[1,0,0],None,`1.0.0`); `alerts-v0.6.1`→(`alerts-`,…); `v1.0.0-rc.1`→pre `rc.1`; `latest`→None; `t`→None.
  - unit `newest_in_series`: picks `alerts-v0.7.0` over `v9.0.0` (other series) and over draft/prerelease/`-rc` tags; `v1.0.0-rc.1` current → `v1.0.0` chosen; equal → None.
  - unit `next_asset_name`: `cc-jamf-protect-alerts-ocsf-0.6.1.crbl` 0.6.1→0.7.0.
  - unit `parse_release_url`: github.com https ok; `http://github.com/...` None; `https://example.com/o/r/releases/download/t/a.crbl` None; loopback ok.
  - CLI `upgrade_moves_to_newer`: member `a` pinned to stub URL `/o/r/releases/download/v1.0.0/p-1.0.0.crbl`; stub `/repos/o/r/releases` lists `v1.0.0`, `v1.1.0` (asset `p-1.1.0.crbl`) → manifest URL/sha now 1.1.0; stdout `upgraded a/gh: v1.0.0 -> v1.1.0`.
  - `upgrade_up_to_date`, `upgrade_skips_non_github_url` (note), `upgrade_unversioned_tag` (note, exit 0, manifest bytes unchanged).
  - `upgrade_alias_across_packs`: `a` has `gh`, `b` does not → only `a` changes, exit 0; `upgrade zz` → exit 1 `no pack has a dependency named zz`.
  - `upgrade_one_failure_continues`: `a/gh` release list 500, `b/gh` fine → `b` upgraded, stderr `error: a/gh: ...`, exit 1, `a` manifest unchanged.

- [ ] **Step 2: Run** — Expected: FAIL.

- [ ] **Step 3: Implement** `src/upgrade.rs`, the GitHub listing, and `Upgrade { alias: Option<String>, #[arg(long)] pack }` (scope: `select(pack, cwd, false)`; `None` → all members). Note lines go to stdout, error lines to stderr.

- [ ] **Step 4: Run** `cargo test`, clippy, fmt — Expected: PASS.

- [ ] **Step 5: Commit** `feat: upgrade dependencies within their release tag series`

### Task 7: README

**Files:**
- Modify: `README.md`

- [ ] **Step 1:** Add a "Workspaces" section before "Manifest": layout sketch, root file and the `packs` override, `init`, `new`, `build`/`check` (whole workspace, `--pack`, all-or-nothing, pruning, `dist/` for Terraform), `add` (latest vs tag; give the tag for multi-pack repos), `remove`, `upgrade` (tag series, no `-rc`, 100-release limit). Update the CLI list (drop `install`, mention it remains as a hidden alias), add `pack-name-mismatch` to the codes table, and fix the stale "check writes nothing" wording only where it is now ambiguous.
- [ ] **Step 2:** `cargo test` (README has no doctests; this is a sanity run) — Expected: PASS.
- [ ] **Step 3: Commit** `docs: workspaces`
