# Remote dependencies and `install` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let a manifest dependency be a hash-pinned remote `.crbl` (`url` + `sha256`), fetched and cached by `build`/`check`, and add `crbl-packer install <alias> <owner>/<repo>@<tag>` that writes such entries from GitHub releases.

**Architecture:** `manifest.rs` gains a `DepSource` enum. A new `fetch.rs` owns HTTP, hashing and the content-addressed cache; `build.rs` calls it for `Url` deps and loads the cached file like any `.crbl`. `github.rs` (release lookup, asset choice, published checksums), `manifest_edit.rs` (text-level upsert) and `install.rs` (orchestration) back the new CLI command.

**Tech Stack:** Rust 2024, clap, ureq 3 (rustls + `platform-verifier`), sha2, serde_json, dirs, tempfile; tests with assert_cmd + tiny_http on loopback.

**Spec:** `docs/superpowers/specs/2026-12-14-remote-deps-design.md`

## Global Constraints

- Each dep has exactly one of `path` / `url`; `url` requires `sha256`; `sha256` without `url` is `manifest-invalid`.
- `sha256`: 64 hex chars, compared case-insensitively, normalised to lowercase.
- URL scheme `https`; `http` only for host `127.0.0.1`, `::1` or `localhost`. Otherwise `manifest-invalid`.
- Cache: `$CRBL_PACKER_CACHE`, else platform cache dir + `crbl-packer`; files at `<cache>/sha256/<hex>.crbl`. Cache hits are re-hashed; mismatching cache files are deleted and re-fetched.
- New codes, both errors: `dep-fetch-failed`, `dep-checksum-mismatch`.
- `User-Agent: crbl-packer/<CARGO_PKG_VERSION>`; follow redirects; TLS trusts the OS store (`RootCerts::PlatformVerifier`).
- GitHub API base `https://api.github.com`, overridable by `CRBL_PACKER_GITHUB_API`; `Authorization: Bearer $GITHUB_TOKEN` when set.
- `install` output: `installed <alias>: <owner>/<repo>@<tag> <asset> sha256:<hex>`. Errors: `error: <message>`, exit 1, manifest untouched. Bad usage exit 2.
- No test mutates process env (`set_var`); env is passed via `assert_cmd` `.env()` or functions take the value as a parameter. No test touches the real internet.
- Existing `path` deps behave exactly as before; golden tests stay green unchanged.
- Gate for every task: `cargo test`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo fmt --check`.

## Review Focus

- **Nested remote dep:** a local source dep whose own `crbl-packer.yml` has a `url` dep must build, using the same cache dir. (Test in Task 2.)
- **GitHub CDN redirect:** release download URLs answer 302 to another host; the build must follow it. (Test in Task 2.)
- **Unusable cache dir** (path is a file, or not writable): `dep-fetch-failed` naming the cache path, no panic. (Test in Task 2.)
- **GitHub API 403 (rate limit):** the error should suggest setting `GITHUB_TOKEN`. (Test in Task 5.)
- **CRLF manifest:** `install` must keep the file's line endings, not produce a mixed file. (Test in Task 4.)

---

### Task 1: Manifest `url` + `sha256`, new diagnostic codes

**Files:**
- Modify: `Cargo.toml` (move `ureq` to `[dependencies]` as `ureq = { version = "3", features = ["platform-verifier"] }`, remove it from dev-deps)
- Modify: `src/manifest.rs`, `src/diag.rs`, `src/build.rs`

**Interfaces:**
- Produces:
  - `pub enum DepSource { Path(PathBuf), Url { url: String, sha256: String } }` (`Debug, PartialEq, Clone`)
  - `pub struct DepSpec { pub alias: String, pub source: DepSource }` (replaces `path` field)
  - `pub fn valid_sha256(s: &str) -> bool`
  - `pub fn url_allowed(url: &str) -> bool` (parse with `ureq::http::Uri`)
  - `Code::DepFetchFailed` → `"dep-fetch-failed"`, `Code::DepChecksumMismatch` → `"dep-checksum-mismatch"`, both `Severity::Error`

- [ ] **Step 1: Write failing unit tests in `src/manifest.rs` tests module**

```rust
#[test]
fn parses_url_dep_and_lowercases_hash() {
    let h = "AB".repeat(32);
    let (m, d) = run(&format!("deps:\n  gh:\n    url: https://h/x.crbl\n    sha256: {h}\n"));
    assert!(d.items.is_empty(), "{:?}", d.items);
    assert_eq!(m.unwrap().deps[0].source,
        DepSource::Url { url: "https://h/x.crbl".into(), sha256: "ab".repeat(32) });
}
// each of these yields None and exactly one ManifestInvalid diag:
#[test] fn path_and_url_together_is_invalid()   // {path: x, url: https://h/x, sha256: <64 hex>}
#[test] fn neither_path_nor_url_is_invalid()    // {sha256: <64 hex>}  and  {}
#[test] fn url_without_sha256_is_invalid()
#[test] fn sha256_without_url_is_invalid()      // {path: x, sha256: <64 hex>}
#[test] fn bad_sha256_is_invalid()              // 63 chars; 64 chars with a 'g'
#[test] fn remote_http_is_invalid()             // http://example.com/x.crbl
#[test] fn loopback_http_is_allowed()           // http://127.0.0.1:8080/x, http://localhost/x, http://[::1]/x
#[test] fn non_http_scheme_is_invalid()         // ftp://h/x, file:///x
```

Update existing tests that construct `DepSpec { path }` to `source: DepSource::Path(..)`.

- [ ] **Step 2: Run, verify failures** — `cargo test --lib manifest` → compile errors / FAIL.

- [ ] **Step 3: Implement.** `RawDep { path: Option<String>, url: Option<String>, sha256: Option<String> }` keeps `deny_unknown_fields`. Shape errors are `Code::ManifestInvalid` on `MANIFEST` with a message naming the alias (e.g. `dep 'gh': give exactly one of path or url`). Add the two `Code` variants. In `build.rs`, match `dep.source`: `Path` keeps today's code; `Url` pushes `DepFetchFailed` "[dep <alias>] remote dependencies are not supported yet" (temporary, replaced in Task 2).

- [ ] **Step 4: Run gate** — `cargo test` all green (golden unchanged), clippy, fmt.

- [ ] **Step 5: Commit** — `feat: url + sha256 dependencies in the manifest`

---

### Task 2: Fetch, verify and cache remote deps in `build`/`check`

**Files:**
- Create: `src/fetch.rs`, `tests/fetch.rs`, `tests/common/mod.rs` (shared tiny_http stub server)
- Modify: `Cargo.toml` (add `sha2`, `dirs`; move `tempfile` to `[dependencies]`), `src/lib.rs`, `src/build.rs`

**Interfaces:**
- Consumes: `DepSource::Url`, `Code::DepFetchFailed`, `Code::DepChecksumMismatch` (Task 1).
- Produces (in `crbl_packer::fetch`):
  - `pub const CACHE_ENV: &str = "CRBL_PACKER_CACHE";`
  - `pub fn default_cache_dir() -> Option<PathBuf>` — env var, else `dirs::cache_dir()?.join("crbl-packer")`
  - `pub fn sha256_hex(bytes: &[u8]) -> String` — lowercase
  - `pub fn agent() -> ureq::Agent` — platform verifier, 60s global timeout, User-Agent per constraints
  - `pub fn download(agent: &ureq::Agent, url: &str, bearer: Option<&str>) -> Result<Vec<u8>, String>` — non-2xx is `Err("HTTP <status> from <url>")`; body limit 256 MiB
  - `pub fn cache_path(cache_dir: &Path, sha256: &str) -> PathBuf`
  - `pub fn store(cache_dir: &Path, sha256: &str, bytes: &[u8]) -> std::io::Result<PathBuf>` — `create_dir_all`, `NamedTempFile::new_in(<cache>/sha256)`, `persist`
  - `pub enum FetchError { Failed(String), Mismatch { expected: String, actual: String } }`
  - `pub fn fetch_cached(agent: &ureq::Agent, url: &str, sha256: &str, cache_dir: Option<&Path>) -> Result<PathBuf, FetchError>` — `None` cache dir → `Failed("no cache directory; set CRBL_PACKER_CACHE")`
- Produces (in `crbl_packer::build`, re-exported from `lib.rs`):
  - `pub struct BuildOptions { pub cache_dir: Option<PathBuf> }`
  - `pub fn build_pack_with(src: &Path, opts: &BuildOptions) -> BuildResult`
  - `build_pack(src)` = `build_pack_with(src, &BuildOptions { cache_dir: fetch::default_cache_dir() })`
- Produces (test helper `tests/common/mod.rs`): `pub struct Stub { pub base: String, pub hits: Arc<Mutex<Vec<String>>> }` and `pub fn serve(routes: Vec<(String, u16, Vec<u8>, Vec<(String, String)>)>) -> Stub` (path, status, body, headers; unknown path → 404; records each request path; thread dies with the process). `pub fn leaf_crbl() -> Vec<u8>` = `PackTree::from_dir("tests/fixtures/packs/leaf-basic").to_crbl_bytes()`.

- [ ] **Step 1: Write failing tests in `tests/fetch.rs`** (each uses a fresh tempdir as cache via `build_pack_with`, a parent pack with `deps: {leaf: {url: <stub>/leaf.crbl, sha256: <hex>}}` and a Chain to `@leaf/<a pipeline in leaf-basic>`):

```rust
#[test] fn downloads_then_builds_offline_from_cache()
    // build 1 ok, hits == ["/leaf.crbl"]; drop stub (or point url at a closed port with same sha) → build 2 ok, no new hit
#[test] fn output_matches_path_dep_on_same_crbl()
    // to_crbl_bytes() equal to a build whose manifest uses path: <file holding leaf_crbl()>
#[test] fn checksum_mismatch_reports_and_caches_nothing()
    // sha256 = "0"*64 → has(DepChecksumMismatch), message contains both hashes, cache/sha256 empty
#[test] fn http_404_is_fetch_failed()
#[test] fn corrupted_cache_file_is_refetched()
    // write junk to cache_path(cache, sha) → build ok, 1 hit, file now hashes to sha
#[test] fn follows_redirect()                       // Review Focus: /leaf.crbl → 302 Location: <stub>/cdn/leaf.crbl
#[test] fn nested_source_dep_with_url_dep_builds()  // Review Focus: parent -path-> mid (has url dep) 
#[test] fn unusable_cache_dir_is_fetch_failed()     // Review Focus: cache_dir is a regular file; message contains its path
```

Plus in `tests/cli.rs`: `build_with_url_dep_uses_cache_env` — `bin().env("CRBL_PACKER_CACHE", tmp).args(["build", ..])` succeeds and `tmp/sha256/<hex>.crbl` exists.

- [ ] **Step 2: Run, verify failures** — `cargo test --test fetch` → compile errors.

- [ ] **Step 3: Implement `src/fetch.rs`** per Interfaces. `fetch_cached` order: cache hit + hash ok → path; hit + bad hash → remove, continue; download; hash; mismatch → `Mismatch` (nothing stored); else `store`. IO errors → `Failed("cache <path>: <err>")`.

- [ ] **Step 4: Wire into `build.rs`.** Thread `&BuildOptions` through `build_inner` (nested deps reuse it). One `fetch::agent()` per top-level build, created lazily on the first `Url` dep. `Url` arm: `Ok(p)` → `PackTree::from_crbl(&p)` (error → `DepInvalid` as for local `.crbl`); `Failed(r)` → `DepFetchFailed` "[dep <a>] cannot fetch <url>: <r>"; `Mismatch` → `DepChecksumMismatch` "[dep <a>] <url>: expected sha256 <e>, got <a>".

- [ ] **Step 5: Run gate** — all green.

- [ ] **Step 6: Commit** — `feat: fetch and cache url dependencies`

---

### Task 3: GitHub release lookup and checksum sources

**Files:**
- Create: `src/github.rs` (unit tests inline)
- Modify: `Cargo.toml` (move `serde_json` to `[dependencies]`), `src/lib.rs`

**Interfaces:**
- Consumes: `fetch::download`, `fetch::agent` (Task 2).
- Produces (in `crbl_packer::github`):
  - `pub const API_ENV: &str = "CRBL_PACKER_GITHUB_API"; pub const DEFAULT_API: &str = "https://api.github.com";`
  - `pub struct RepoRef { pub owner: String, pub repo: String, pub tag: String }`
  - `pub fn parse_repo_ref(s: &str) -> Result<RepoRef, String>` — `owner/repo@tag`, all three non-empty, split at first `@`
  - `pub struct Asset { pub name: String, pub url: String, pub digest: Option<String> }` (`url` = `browser_download_url`; `digest` = hex after `sha256:` prefix, lowercased; other prefixes → `None`)
  - `pub struct Release { pub assets: Vec<Asset> }`
  - `pub fn fetch_release(agent: &ureq::Agent, api: &str, r: &RepoRef, token: Option<&str>) -> Result<Release, String>` — GET `{api}/repos/{owner}/{repo}/releases/tags/{tag}`; 404 → `release <tag> not found in <owner>/<repo>`; 403/429 → message ending `set GITHUB_TOKEN to raise the GitHub API rate limit`
  - `pub fn choose_asset<'a>(rel: &'a Release, wanted: Option<&str>) -> Result<&'a Asset, String>` — errors list `.crbl` asset names
  - `pub fn parse_sha256_file(text: &str) -> Option<String>` — first whitespace token if 64 hex
  - `pub fn parse_sha256sums(text: &str, name: &str) -> Option<String>` — line `<hex>  <name>` or `<hex> *<name>`
  - `pub fn published_checksums(agent: &ureq::Agent, rel: &Release, asset: &Asset, token: Option<&str>) -> Result<Vec<(String, String)>, String>` — `(source label, hex)` from `digest`, `<asset>.sha256`, `SHA256SUMS` (a missing line counts as absent)

- [ ] **Step 1: Write failing unit tests**

```rust
#[test] fn repo_ref_parses()           // "madetech/x@alerts-v0.6.1" → owner madetech, repo x, tag alerts-v0.6.1
#[test] fn repo_ref_rejects_bad()      // "x@t", "o/r", "o/r@", "/r@t", "o/@t"
#[test] fn chooses_single_crbl()       // assets [a.crbl, SHA256SUMS] → a.crbl
#[test] fn ambiguous_crbl_lists_names()// [a.crbl, b.crbl] → Err containing "a.crbl" and "b.crbl"
#[test] fn no_crbl_is_error()
#[test] fn explicit_asset_must_exist() // wanted "c.crbl" absent → Err; wanted "b.crbl" → b
#[test] fn sha256_file_forms()         // "<hex>\n", "<hex>  a.crbl\n", "nothex\n" → None
#[test] fn sha256sums_finds_line()     // two lines, binary-mode '*' form, missing name → None
#[test] fn release_json_parses_digest()// serde from a JSON literal with digest "sha256:AB.." → Some("ab..")
```

- [ ] **Step 2: Run, verify failures** — `cargo test --lib github`.
- [ ] **Step 3: Implement** per Interfaces (serde structs private; `fetch_release` uses `fetch::download` with the bearer token and `Accept: application/vnd.github+json` — extend `download` with an optional accept header only if needed, keeping its signature compatible for Task 2 callers).
- [ ] **Step 4: Run gate.**
- [ ] **Step 5: Commit** — `feat: GitHub release lookup for install`

---

### Task 4: Text-level manifest upsert

**Files:**
- Create: `src/manifest_edit.rs` (unit tests inline)
- Modify: `src/lib.rs`

**Interfaces:**
- Consumes: `manifest::parse_manifest`, `manifest::DepSource` (Task 1).
- Produces (in `crbl_packer::manifest_edit`):
  - `pub enum Upsert { Created, Added, Replaced { was_path: bool } }`
  - `pub fn upsert_url_dep(existing: Option<&str>, alias: &str, url: &str, sha256: &str) -> Result<(String, Upsert), String>`

Rules (from the spec): no file → `deps:\n  <alias>:\n    url: <url>\n    sha256: <hex>\n`. Existing text that `parse_manifest` rejects → `Err` ("fix crbl-packer.yml first"). Find the column-0 `deps:` line; anything after `deps:` other than a comment (flow style, `{}`, anchors) → `Err` that includes the entry to add by hand. Entry indent = indent of the first non-blank, non-comment line under `deps:`; child indent from that entry's first child line (default entry indent + 2; entry indent 2 if `deps:` is empty). An entry key must match `^<indent>[a-z0-9_-]+:\s*(#.*)?$` exactly, otherwise `Err`. Replace = the key line through its last more-indented non-blank line. Append = after the last entry's last line (trailing comments/blank lines stay below the new entry). No `deps:` → append `deps:` section at end (ensure preceding newline). Keep the file's newline style (`\r\n` if the text contains it). Finally re-parse the result: alias must be `DepSource::Url` with the given values and every other dep equal to before, else `Err`.

- [ ] **Step 1: Write failing unit tests**

```rust
#[test] fn creates_new_manifest()
#[test] fn appends_and_keeps_comments_and_order()   // "# top\ndeps:\n  zeta: # z\n    path: z\n" → zeta lines byte-identical, new entry after
#[test] fn appends_before_trailing_comment()        // "deps:\n  a:\n    path: a\n# end\n" → new entry before "# end"
#[test] fn replaces_url_entry_in_place()            // middle of three entries; neighbours unchanged; Upsert::Replaced{was_path:false}
#[test] fn replaces_path_entry_reports_was_path()
#[test] fn respects_four_space_indent()
#[test] fn adds_deps_section_when_missing()         // "# nothing\n" (valid, no deps) → Added
#[test] fn refuses_flow_style()                     // "deps: {a: {path: x}}\n" and "deps: {}\n" → Err containing "url:"
#[test] fn refuses_invalid_existing()               // "deps:\n  a:\n    nope: 1\n"
#[test] fn refuses_quoted_key()                     // "deps:\n  \"a\":\n    path: x\n"
#[test] fn keeps_crlf()                             // Review Focus: CRLF in → every line CRLF out, no bare "\n"
```

- [ ] **Step 2: Run, verify failures** — `cargo test --lib manifest_edit`.
- [ ] **Step 3: Implement** per the rules above.
- [ ] **Step 4: Run gate.**
- [ ] **Step 5: Commit** — `feat: text-level manifest upsert for install`

---

### Task 5: `install` command, docs

**Files:**
- Create: `src/install.rs`, `tests/install.rs`
- Modify: `src/main.rs`, `src/lib.rs`, `README.md`, `docs/superpowers/specs/2026-12-11-crbl-packer-design.md` (non-goal line: append "— see `2026-12-14-remote-deps-design.md`")

**Interfaces:**
- Consumes: Tasks 2–4 (`fetch::*`, `github::*`, `manifest_edit::upsert_url_dep`, `layout::{MANIFEST, MANIFEST_MISNAMED}`, `tree::PackTree::from_crbl`).
- Produces:
  - `pub struct InstallArgs { pub alias: String, pub repo: RepoRef, pub asset: Option<String>, pub src: PathBuf, pub api: String, pub token: Option<String>, pub cache_dir: Option<PathBuf> }`
  - `pub fn install(args: &InstallArgs) -> anyhow::Result<Vec<String>>` — returns stdout lines (notes, then the `installed …` line); writes nothing on any error
  - CLI: `Install { alias: String, #[arg(value_name = "OWNER/REPO@TAG")] repo: String, #[arg(long)] asset: Option<String>, #[arg(default_value = ".")] src: PathBuf }`; `main.rs` reads `CRBL_PACKER_GITHUB_API`, `GITHUB_TOKEN`, `default_cache_dir()`

Order inside `install`: validate alias (`valid_alias`) and that `src` is a dir without `crbl-packer.yaml` → read existing manifest → `fetch_release` → `choose_asset` → `download` → `sha256_hex` → `published_checksums` (any disagreeing → `Err` naming the source and both hashes; none → note `no published checksum found for <asset>`) → `PackTree::from_crbl` on a temp file (invalid → `Err`) → `store` in cache (if a cache dir is available) → `upsert_url_dep` → atomic write (`NamedTempFile` in `src` + `persist`). `Replaced { was_path: true }` adds note `replaced path dependency <alias>`.

- [ ] **Step 1: Write failing CLI tests in `tests/install.rs`** (stub from `tests/common` serves `/repos/o/r/releases/tags/t` JSON with `browser_download_url`s pointing back at the stub; run `crbl-packer install` with `.env("CRBL_PACKER_GITHUB_API", stub.base).env("CRBL_PACKER_CACHE", tmp).env_remove("GITHUB_TOKEN")`):

```rust
#[test] fn installs_single_asset_into_new_manifest()   // stdout == "installed gh: o/r@t a.crbl sha256:<hex>\n" ; manifest parses to Url{<stub>/dl/a.crbl, hex}; cache file exists; then `build` succeeds offline
#[test] fn asset_flag_picks_among_several()
#[test] fn ambiguous_assets_fail_and_list_names()     // exit 1, stderr has both names, no manifest created
#[test] fn missing_tag_fails()                        // 404 → stderr "release t not found in o/r"
#[test] fn sha256sums_match_passes() / sha256sums_mismatch_fails()
#[test] fn dot_sha256_match_passes() / dot_sha256_mismatch_fails()
#[test] fn api_digest_mismatch_fails()
#[test] fn no_checksum_prints_note()
#[test] fn non_crbl_asset_fails()                     // --asset SHA256SUMS → exit 1, manifest untouched
#[test] fn reinstall_upgrades_entry()                 // existing manifest with comments + other dep: only the alias block changes
#[test] fn sends_github_token()                       // .env("GITHUB_TOKEN","tkn") → stub saw "Authorization: Bearer tkn" on the API call
#[test] fn rate_limited_api_suggests_token()          // Review Focus: 403 → stderr contains "GITHUB_TOKEN"
#[test] fn every_failure_leaves_manifest_untouched()  // byte compare before/after on the failing cases above
```

(Extend the stub to record request headers if `sends_github_token` needs it.)

- [ ] **Step 2: Run, verify failures** — `cargo test --test install`.
- [ ] **Step 3: Implement `src/install.rs` and the CLI variant** per Interfaces.
- [ ] **Step 4: README.** Document: the `url`/`sha256` dep form and its rules; the cache location and `CRBL_PACKER_CACHE`; `install` usage, asset choice, checksum cross-check, upgrade by re-running, `GITHUB_TOKEN`, `CRBL_PACKER_GITHUB_API`; the two new rows in the diagnostic table; the offline alternative (commit the `.crbl`, use `path:`); remove "Dependencies are local paths" from the intro. Update the v1 spec non-goal line.
- [ ] **Step 5: Run gate.**
- [ ] **Step 6: Manual smoke (real network, not automated)** in the scratchpad:
  `crbl-packer install gh madetech/cribl-ocsf-mapping-github@v1.0.0 <dir>` and
  `crbl-packer install jamf madetech/cribl-ocsf-mapping-jamf-protect-alerts@alerts-v0.6.1 <dir>`, then `crbl-packer build <dir> -o <out>` with a route to `@gh/github_audit_ocsf` and a Chain to `@jamf/jamf_common_select_records`. Expected: both installs verify a published checksum, build exits 0.
- [ ] **Step 7: Commit** — `feat: install command for GitHub release packs`
