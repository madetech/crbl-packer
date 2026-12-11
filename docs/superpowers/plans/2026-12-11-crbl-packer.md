# crbl-packer Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Rust CLI that builds a flat, importable Cribl `.crbl` from a pack source that declares reuse of other packs (Chain references, `@include` splicing, lookup references), with sample projects that serve as golden tests and a Dockerised Cribl end-to-end harness.

**Architecture:** A pack is an in-memory `PackTree` (path → bytes). `build_pack` recursively builds source-dir dependencies, vendors each dependency into the output under an `alias__` namespace (rewriting internal references through a single reference catalogue), then resolves the parent's `@alias/...` references and `@include` placeholders. Only files that actually change are re-serialised; output is a deterministic tar.gz.

**Tech Stack:** Rust (stable, 1.100), clap 4 (derive), serde + serde_yaml_ng (order-preserving `Mapping`), regex, tar + flate2, thiserror, anyhow (bin only). Dev: tempfile, assert_cmd, predicates, pretty_assertions, testcontainers (sync runner), reqwest (blocking, json), tiny_http, serde_json. CI: GitHub Actions.

**Spec:** `docs/superpowers/specs/2026-12-11-crbl-packer-design.md`

## Global Constraints

- Manifest file: `crbl-packer.yml` at pack source root; never copied to output.
- Alias: `[a-z0-9_-]+`, no `__` (plan adds: no leading/trailing `_`, so `a___x` can't be ambiguous).
- Namespace separator `__`; vendored name = `<alias>__<name>`; nests for transitive deps (`mid__leaf__x`).
- Reference syntax: `@<alias>/<name>`. Parent sites in v1: Chain `conf.processor`, Lookup `conf.file`, `route.yml` route `pipeline`, and `@include` placeholder (`conf.from`, `conf.pipeline`).
- `@include` ≡ Chain. Filter evaluated once into `__crblpacker_inc_<n>`; spliced filter `__crblpacker_inc_<n> && (<fn filter>)`; group IDs prefixed `<vendored pipeline id>__<gid>`; `disabled: true` placeholder removed; `final` on spliced functions kept.
- Not vendored from deps: `route.yml`, `package.json`, `README.md`, `default/pack.yml`, `crbl-packer.yml`.
- Vendor *all* dependency assets. Unknown dependency files → warning, not copied.
- Errors never stop at the first: all diagnostics are collected and printed.
- Parent files without `@` references are copied byte-for-byte (comments preserved).
- Output `.crbl`: entries sorted by path, mtime 0, uid/gid 0, mode 0644 files / 0755 dirs, gzip header mtime 0 and no filename.
- Cribl image pinned in `tests/e2e/CRIBL_IMAGE` (one line, `cribl/cribl:<tag>`), read by both the reference-export script and the e2e harness.
- Pack layout facts come from `docs/cribl-format-notes.md` (Task 1). Where the notes contradict the layout in this plan, the notes win: change `src/layout.rs` and the affected test data. If a difference changes *behaviour*, not just a path or key name (e.g. lookups need a metadata file), stop and raise it with the user.

**Calls made while planning (not in spec):**
- Include cycles can't occur: `@include` only targets dependencies, which are fully built before the parent. So `err-cycle` tests a manifest dependency cycle.
- The "unrewritten name" warning checks lookup filenames only. Pipeline IDs and var names are common words (`normalize`, `env`) and would make the warning noisy.
- The `crbl-dep` fixture depends on the real Cribl export from Task 1, not a generated tarball, so the real format is under test.
- The e2e fixture events use `hostname`, not `host`, because the spec ignores Cribl's `host` metadata field when comparing.
- `@include` with `final: true` on the placeholder is an error (`include-final`); a final placeholder has no chain equivalent.

## Review Focus

1. **Parent YAML with no references gets reformatted.** The user expects untouched files to come out byte-identical, comments included. Test: Task 6 `untouched_parent_file_is_byte_identical`.
2. **A failed build overwrites or leaves behind the `-o` artifact.** A stale or partial `.crbl` could get deployed. Test: Task 9 `failed_build_keeps_existing_output`.
3. **Malformed YAML in a parent or dependency file.** Expect a `yaml-invalid` error naming the file, not a panic. Tests: Task 5 `invalid_dep_yaml_reports_file`, Task 6 `invalid_parent_yaml_reports_file`.
4. **Dependency path missing, or not a valid `.crbl`.** Expect `dep-not-found` / `dep-invalid` naming the path. Test: Task 8 `missing_dep_reports_path`, `corrupt_crbl_dep_reports_path`.
5. **Malformed `@` references** (`@leaf`, `@/x`, an `@include` with no `from`). Expect a `malformed-ref` error, never silently passing through. Tests: Task 6 `malformed_refs_are_errors`, Task 7 `include_missing_from_is_malformed`.

---

## File Structure

```
Cargo.toml
.github/workflows/ci.yml
README.md
docs/cribl-format-notes.md            # Task 1: ground truth from Docker
scripts/cribl-reference-export.sh     # Task 1
src/
  main.rs        # CLI (clap), printing, exit codes
  lib.rs         # pub mods + re-exports
  layout.rs      # every pack path/key constant; the only place layout lives
  tree.rs        # PackTree: load dir/.crbl, write dir, deterministic .crbl
  diag.rs        # Code, Severity, Diag, Diagnostics
  manifest.rs    # crbl-packer.yml parsing + alias rules
  yaml.rs        # parse/serialise helpers that emit yaml-invalid diags
  catalogue.rs   # reference catalogue table + rewriting of vendored content
  vendor.rs      # namespacing a dependency tree into the output
  resolve.rs     # DepIndex + parent @alias/... resolution
  include.rs     # @include splicing
  build.rs       # orchestration, recursion, dep cycles, leftover check
tests/
  tree.rs  build.rs  cli.rs  golden.rs  e2e.rs
  e2e/{cribl.rs, listener.rs, compare.rs, CRIBL_IMAGE}
  fixtures/
    reference/reference.crbl          # Task 1
    packs/leaf-basic/  packs/mid/      # shared dependency sources
    cases/<case>/src/                  # pack source to build
    cases/<case>/expected/tree/        # golden output tree (success cases)
    cases/<case>/expected/diagnostics.txt
    cases/<case>/e2e/{input.ndjson, expected.ndjson, ignore.txt}
```

---

### Task 1: Capture Cribl ground truth via Docker

No Rust. Produces the real export and the answers every later task depends on.

**Files:**
- Create: `scripts/cribl-reference-export.sh`, `tests/e2e/CRIBL_IMAGE`, `tests/fixtures/reference/reference.crbl`, `docs/cribl-format-notes.md`

**Interfaces:**
- Produces: `tests/fixtures/reference/reference.crbl` (pack id `reference`), `tests/e2e/CRIBL_IMAGE`, and `docs/cribl-format-notes.md` answering every question below.

- [ ] **Step 1: Pin the image.** `docker pull cribl/cribl:latest`, read its version (`docker run --rm cribl/cribl:latest cat /opt/cribl/package.json | grep version` or the API `/api/v1/system/info`), and write `cribl/cribl:<that version tag>` to `tests/e2e/CRIBL_IMAGE`. Use the version tag, not `latest`.

- [ ] **Step 2: Write `scripts/cribl-reference-export.sh`.** It must be idempotent and runnable by anyone. It:
  - starts the image from `CRIBL_IMAGE` on port 19000;
  - waits for `/api/v1/health`;
  - logs in with admin/admin and handles any first-login password change;
  - creates pack `reference` through the REST API (find the endpoints via the API docs the instance serves) with:
    - lookup `hosts.csv` (`hostname,owner` / `web01,team-a` / `db01,team-b`);
    - pack var `env_tag` = `'prod'`;
    - pipeline `inner` holding one function group `g1` containing an Eval, plus a second Eval with `final: true`;
    - pipeline `outer` with an Eval, a Lookup on `hosts.csv`, and a Chain to `inner`;
    - pipeline `mid__leaf__deep` (proves `__` IDs are accepted);
    - a route sending everything to `outer`;
  - exports the pack to `tests/fixtures/reference/reference.crbl`;
  - stops the container.

- [ ] **Step 3: Run it.** Run `bash scripts/cribl-reference-export.sh`. Expected: exit 0, and `tar tzvf tests/fixtures/reference/reference.crbl` lists a `package.json` and `inner`/`outer` pipeline confs.

- [ ] **Step 4: Write `docs/cribl-format-notes.md`.** Answer each question with evidence (file excerpts or API responses):
  1. Full `tar tzvf` listing. Are entries at the root or under a top folder? Are directory entries present? What modes and mtimes do they use?
  2. Exact paths of pipelines, `route.yml`, lookups, vars, samples, parsers, regexes, schemas and grok. Are there metadata files (e.g. a lookups index)?
  3. The YAML shape of `conf.yml`: `functions`, `groups`, `groupId`, `final`, `filter`, `disabled`, and Chain `conf.processor`'s value for a pipeline in the same pack.
  4. The shapes of `route.yml` and `vars.yml`.
  5. The Lookup function's `conf.file` value. The Parser function's field naming a library parser, if any; add it to the catalogue in Task 4.
  6. Whether an ID like `mid__leaf__deep` was accepted.
  7. **Final-in-chain:** send an event through `outer` and confirm whether functions after the Chain in `outer` run when `inner` hits a `final` function. If they *do* run, stop and raise it with the user, because the spec's `@include` equivalence assumption is wrong.
  8. The REST endpoints and payloads for: login, pack import from a `.crbl` upload, creating an HTTP-type source, creating a Webhook destination, setting routes to a pack (how a route names a pack, e.g. `pack:<id>`), and pack delete. Task 11 uses these verbatim.

- [ ] **Step 5: Commit**
```bash
git add scripts tests/e2e/CRIBL_IMAGE tests/fixtures/reference docs/cribl-format-notes.md
git commit -m "chore: capture Cribl reference export and format notes"
```

---

### Task 2: Crate scaffold, layout, diagnostics, PackTree, CI

**Files:**
- Create: `Cargo.toml`, `src/lib.rs`, `src/main.rs` (stub `fn main() {}`), `src/layout.rs`, `src/diag.rs`, `src/tree.rs`, `tests/tree.rs`, `.github/workflows/ci.yml`, `.gitignore` (`/target`)

**Interfaces:**
- Produces:
```rust
// layout.rs  (values per docs/cribl-format-notes.md)
pub const MANIFEST: &str = "crbl-packer.yml";
pub const SEP: &str = "__";
pub const PIPELINES_DIR: &str = "default/pipelines/";
pub const ROUTES: &str = "default/pipelines/route.yml";
pub const VARS: &str = "default/vars.yml";
pub const PREFIXED_FILE_DIRS: &[&str] = &["data/lookups/", "data/samples/", "default/grok/", "default/schemas/"];
pub const KEYED_YML: &[&str] = &["default/vars.yml", "default/parsers.yml", "default/regexes.yml", "default/schemas.yml", "default/samples.yml"];
pub const NOT_VENDORED: &[&str] = &["package.json", "README.md", "default/pack.yml", ROUTES, MANIFEST];
pub fn pipeline_conf(id: &str) -> String;           // "default/pipelines/<id>/conf.yml"
pub fn pipeline_id_of(path: &str) -> Option<&str>;  // inverse, None for route.yml/others

// diag.rs
pub enum Severity { Error, Warning }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Code { ManifestInvalid, InvalidAlias, DepNotFound, DepInvalid, DepCycle, UnknownAlias,
  UnknownPipeline, UnknownLookup, MalformedRef, Collision, IncludeFinal, LeftoverRef,
  YamlInvalid, UnrewrittenName, UnknownDepFile }
impl Code { pub fn as_str(self) -> &'static str; pub fn severity(self) -> Severity }
  // as_str = kebab-case of variant name ("unknown-alias"); severity Warning only for UnrewrittenName, UnknownDepFile
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diag { pub code: Code, pub file: Option<String>, pub message: String }
impl Diag { pub fn new(code: Code, file: Option<&str>, message: impl Into<String>) -> Self }
impl Display for Diag  // "error[unknown-alias] default/pipelines/main/conf.yml: <message>" (file part omitted if None)
#[derive(Debug, Default, Clone)]
pub struct Diagnostics { pub items: Vec<Diag> }
impl Diagnostics { pub fn push(&mut self, d: Diag); pub fn has_errors(&self) -> bool;
  pub fn has_warnings(&self) -> bool; pub fn sorted_lines(&self) -> Vec<String>; pub fn extend(&mut self, other: Diagnostics) }

// tree.rs
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PackTree { /* BTreeMap<String, Vec<u8>>, keys forward-slash relative, no "./" */ }
#[derive(Debug, thiserror::Error)] pub enum TreeError { #[error("{path}: {source}")] Io { path: PathBuf, source: io::Error }, #[error("{path}: not a valid .crbl: {reason}")] Invalid { path: PathBuf, reason: String } }
impl PackTree {
  pub fn new() -> Self;
  pub fn load(path: &Path) -> Result<Self, TreeError>;       // dir → from_dir, file → from_crbl
  pub fn from_dir(path: &Path) -> Result<Self, TreeError>;   // skips .git/ and .DS_Store
  pub fn from_crbl(path: &Path) -> Result<Self, TreeError>;  // strips top folder if notes say exports have one
  pub fn get(&self, path: &str) -> Option<&[u8]>;
  pub fn insert(&mut self, path: impl Into<String>, bytes: Vec<u8>) -> Option<Vec<u8>>;
  pub fn remove(&mut self, path: &str) -> Option<Vec<u8>>;
  pub fn contains(&self, path: &str) -> bool;
  pub fn paths(&self) -> impl Iterator<Item = &str>;
  pub fn write_dir(&self, path: &Path) -> io::Result<()>;
  pub fn to_crbl_bytes(&self) -> io::Result<Vec<u8>>;        // layout mirrors reference export (notes Q1)
  pub fn write_crbl(&self, path: &Path) -> io::Result<()>;   // write to sibling temp file then rename (atomic)
}
```

- [ ] **Step 1: `cargo init --lib --name crbl-packer`, add `[[bin]] name = "crbl-packer" path = "src/main.rs"` and the dependencies from Tech Stack.** Add `[features] e2e = []`.

- [ ] **Step 2: Write failing tests in `tests/tree.rs`**
```rust
fn sample(order_reversed: bool) -> PackTree {
    let mut files = vec![
        ("package.json", "{}"),
        ("default/pipelines/main/conf.yml", "functions: []\n"),
        ("data/lookups/a.csv", "k,v\n"),
    ];
    if order_reversed { files.reverse(); }
    let mut t = PackTree::new();
    for (p, c) in files { t.insert(p, c.as_bytes().to_vec()); }
    t
}
#[test] fn crbl_roundtrip_preserves_files()   // write_crbl to tempdir, from_crbl, assert_eq!(back, sample(false))
#[test] fn dir_roundtrip_preserves_files()    // write_dir, from_dir, assert_eq!
#[test] fn crbl_bytes_are_reproducible()      // assert_eq!(sample(false).to_crbl_bytes()?, sample(true).to_crbl_bytes()?)
#[test] fn loads_reference_export() {
    let t = PackTree::load(Path::new("tests/fixtures/reference/reference.crbl")).unwrap();
    assert!(t.contains("package.json"));
    assert!(t.contains(&layout::pipeline_conf("outer")));
}
#[test] fn from_crbl_rejects_garbage()        // file containing b"not gzip" → Err(TreeError::Invalid{..})
#[test] fn diag_display() {
    let d = Diag::new(Code::UnknownAlias, Some("default/pipelines/main/conf.yml"), "unknown alias 'x'");
    assert_eq!(d.to_string(), "error[unknown-alias] default/pipelines/main/conf.yml: unknown alias 'x'");
    assert_eq!(Diag::new(Code::UnrewrittenName, None, "m").to_string(), "warning[unrewritten-name]: m");
}
```

- [ ] **Step 3: Run `cargo test --test tree`.** Expected: compile FAIL (items undefined).

- [ ] **Step 4: Implement `layout.rs`, `diag.rs`, `tree.rs`, `lib.rs`** (`pub mod` each).

- [ ] **Step 5: Run `cargo test --test tree`.** Expected: 6 passed.

- [ ] **Step 6: Add `.github/workflows/ci.yml`.** On push/PR, run `test` on ubuntu-latest: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`. (Task 11 adds the e2e job.)

- [ ] **Step 7: Commit** — `git commit -m "feat: PackTree, diagnostics, layout constants, CI"`

---

### Task 3: Manifest

**Files:**
- Create: `src/manifest.rs`, `src/yaml.rs` (unit tests inline)

**Interfaces:**
- Consumes: `Diagnostics`, `Diag`, `Code`.
- Produces:
```rust
// yaml.rs
pub fn parse(bytes: &[u8], file: &str, diags: &mut Diagnostics) -> Option<serde_yaml_ng::Value>; // YamlInvalid on failure
pub fn to_bytes(v: &serde_yaml_ng::Value) -> Vec<u8>;
// manifest.rs
#[derive(Debug, PartialEq)] pub struct DepSpec { pub alias: String, pub path: PathBuf } // path = base_dir.join(raw), not canonicalised
#[derive(Debug, PartialEq)] pub struct Manifest { pub deps: Vec<DepSpec> }                // sorted by alias
pub fn parse_manifest(bytes: &[u8], base_dir: &Path, diags: &mut Diagnostics) -> Option<Manifest>;
pub fn valid_alias(a: &str) -> bool;
```

- [ ] **Step 1: Write failing tests (in `src/manifest.rs`)**
```rust
#[test] fn parses_deps_sorted_by_alias() {
    let m = parse_manifest(b"deps:\n  zeta: {path: z}\n  alpha: {path: ../a.crbl}\n", Path::new("/base"), &mut d).unwrap();
    assert_eq!(m.deps, vec![DepSpec{alias:"alpha".into(), path:"/base/../a.crbl".into()}, DepSpec{alias:"zeta".into(), path:"/base/z".into()}]);
}
#[test] fn rejects_bad_aliases() {
    for a in ["Bad", "a__b", "_a", "a_", "a/b", "", "a.b"] { assert!(!valid_alias(a), "{a}"); }
    for a in ["a", "a_b", "a-b", "common2"] { assert!(valid_alias(a), "{a}"); }
}
#[test] fn bad_alias_in_manifest_is_error()   // "deps:\n  a__b: {path: x}\n" → one Diag code InvalidAlias, file Some("crbl-packer.yml")
#[test] fn missing_path_is_manifest_invalid() // "deps:\n  a: {}\n" → ManifestInvalid
#[test] fn unknown_key_is_manifest_invalid()  // "dependencies:\n  a: {path: x}\n" → ManifestInvalid (deny_unknown_fields)
#[test] fn bad_yaml_is_yaml_invalid()         // "deps: [" → YamlInvalid
```

- [ ] **Step 2: Run `cargo test manifest`.** Expected: FAIL.
- [ ] **Step 3: Implement.** Use serde structs with `#[serde(deny_unknown_fields)]` and a `BTreeMap<String, RawDep>` for deps, which gives alias sorting for free.
- [ ] **Step 4: Run `cargo test manifest`.** Expected: 6 passed.
- [ ] **Step 5: Commit** — `feat: manifest parsing and alias rules`

---

### Task 4: Reference catalogue (rewriting vendored content)

**Files:**
- Create: `src/catalogue.rs` (unit tests inline)

**Interfaces:**
- Consumes: `Diagnostics`.
- Produces:
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum Kind { Pipeline, Lookup, Var, Schema }
#[derive(Debug, Default, Clone)]
pub struct Renames { pub pipelines: BTreeMap<String,String>, pub lookups: BTreeMap<String,String>,
                     pub vars: BTreeMap<String,String>, pub schemas: BTreeMap<String,String> } // old → new
impl Renames { pub fn get(&self, k: Kind) -> &BTreeMap<String,String> }
/// function id, path inside the function object, kind — the single table to extend
pub const STRUCTURED: &[(&str, &[&str], Kind)] = &[
    ("chain",  &["conf", "processor"], Kind::Pipeline),
    ("lookup", &["conf", "file"],      Kind::Lookup),
    // + parser library field if docs/cribl-format-notes.md Q5 found one
];
/// regex with named group `name`, kind
pub const EXPR: &[(&str, Kind)] = &[
    (r#"C\.Lookup\(\s*['"](?P<name>[^'"]+)['"]"#,        Kind::Lookup),
    (r#"C\.vars\.(?P<name>[A-Za-z_$][\w$]*)"#,             Kind::Var),
    (r#"C\.vars\[\s*['"](?P<name>[^'"]+)['"]\s*\]"#,       Kind::Var),
    (r#"C\.Schema\(\s*['"](?P<name>[^'"]+)['"]"#,          Kind::Schema),
];
pub fn rewrite_expr(expr: &str, r: &Renames) -> String;
/// Rewrites one pipeline conf in place: STRUCTURED fields exactly; every other string under
/// `functions[*].filter` and `functions[*].conf` via rewrite_expr; never touches `description`.
/// Then warns (UnrewrittenName) for any remaining occurrence of an old lookup filename
/// in those strings that is not part of its new (prefixed) name.
pub fn rewrite_pipeline(conf: &mut serde_yaml_ng::Value, r: &Renames, file: &str, diags: &mut Diagnostics);
```

- [ ] **Step 1: Write failing tests**, with fixture `renames()` = pipelines `tag→leaf__tag`, lookups `hosts.csv→leaf__hosts.csv`, vars `env_tag→leaf__env_tag`, schemas `s1→leaf__s1`:
```rust
#[test] fn rewrites_expressions() {
    assert_eq!(rewrite_expr(r#"C.Lookup('hosts.csv','hostname') && C.vars.env_tag && C.vars['env_tag'] && C.Schema("s1")"#, &renames()),
               r#"C.Lookup('leaf__hosts.csv','hostname') && C.vars.leaf__env_tag && C.vars['leaf__env_tag'] && C.Schema("leaf__s1")"#);
}
#[test] fn var_prefix_is_not_rewritten()   // rewrite_expr("C.vars.env_tag_other", ..) unchanged
#[test] fn unknown_names_unchanged()       // rewrite_expr("C.Lookup('other.csv')", ..) unchanged
#[test] fn rewrites_chain_and_lookup_fields() {
    // conf: functions: [{id: chain, conf: {processor: tag}}, {id: lookup, conf: {file: hosts.csv}}, {id: chain, conf: {processor: other}}]
    // assert processors == ["leaf__tag", "other"], file == "leaf__hosts.csv", diags empty
}
#[test] fn rewrites_filter_and_nested_conf_strings()
    // {id: eval, filter: "C.vars.env_tag=='x'", conf: {add: [{name: a, value: "C.vars.env_tag"}]}} → both leaf__env_tag
#[test] fn warns_on_unrewritten_lookup_name()
    // {id: eval, conf: {add: [{name: n, value: "'hosts.csv'"}]}} → value unchanged; one Diag UnrewrittenName, file Some("f.yml"), message contains "hosts.csv"
#[test] fn description_is_left_alone()
    // {id: eval, description: "uses hosts.csv and C.vars.env_tag", conf: {}} → unchanged, no diags
```
- [ ] **Step 2: Run `cargo test catalogue`.** Expected: FAIL.
- [ ] **Step 3: Implement.** Compile the regexes once (`std::sync::LazyLock`). Do replacement by named-group span so the surrounding text is untouched.
- [ ] **Step 4: Run `cargo test catalogue`.** Expected: 7 passed.
- [ ] **Step 5: Commit** — `feat: reference catalogue for vendored content`

---

### Task 5: Vendoring a dependency

**Files:**
- Create: `src/vendor.rs` (unit tests inline)

**Interfaces:**
- Consumes: `PackTree`, `layout::*`, `catalogue::{Renames, rewrite_pipeline}`, `yaml::{parse,to_bytes}`, `Diagnostics`.
- Produces:
```rust
#[derive(Debug, Clone, PartialEq)]
pub struct VendoredDep { pub alias: String, pub pipelines: BTreeSet<String>, pub lookups: BTreeSet<String> } // ORIGINAL names
/// Inserts the dep's assets into `out` under `<alias>__`. Never overwrites: an existing path or
/// keyed-YAML key → Collision error and that asset is skipped. NOT_VENDORED files are skipped
/// silently; any other file outside PIPELINES_DIR / PREFIXED_FILE_DIRS / KEYED_YML → UnknownDepFile warning.
pub fn vendor(dep: &PackTree, alias: &str, out: &mut PackTree, diags: &mut Diagnostics) -> VendoredDep;
```
Order inside `vendor`:
1. Compute `Renames` from the dep: pipeline dirs, lookup filenames, `vars.yml` keys and `schemas.yml` keys.
2. Copy pipeline dirs. Run `rewrite_pipeline` on every `conf.yml` and copy any other file in a pipeline dir unchanged.
3. Copy `PREFIXED_FILE_DIRS` files with prefixed filenames.
4. Merge `KEYED_YML` files: prefix the top-level keys and append them after the parent's keys, creating the file if the parent lacks it. In `samples.yml`, rewrite string values equal to an original sample filename.

- [ ] **Step 1: Write failing tests.** Build `dep()` in code with these files:
  - `package.json`, `README.md`, `default/pack.yml`, `default/pipelines/route.yml`;
  - `normalize/conf.yml` = functions `[{id: chain, conf: {processor: tag}}, {id: lookup, conf: {file: hosts.csv}}]`;
  - `tag/conf.yml` = functions `[{id: eval, conf: {add: [{name: t, value: C.vars.env_tag}]}}]`;
  - `data/lookups/hosts.csv`;
  - `default/vars.yml` = `env_tag: {type: string, value: "'prod'"}`, shaped per the notes;
  - `default/parsers.yml` = `p1: {type: csv}`;
  - `default/weird.yml`.

  The parent `out` holds `default/vars.yml` = `parent_var: {type: string, value: "'x'"}`.
```rust
#[test] fn vendors_under_prefix() {
    let v = vendor(&dep(), "leaf", &mut out, &mut d);
    assert!(out.contains("default/pipelines/leaf__normalize/conf.yml"));
    assert!(out.contains("default/pipelines/leaf__tag/conf.yml"));
    assert!(out.contains("data/lookups/leaf__hosts.csv"));
    for p in ["package.json", "README.md", "default/pack.yml", "default/pipelines/route.yml"] { assert!(!out.contains(p)); }
    // normalize: processor == "leaf__tag", file == "leaf__hosts.csv"; tag: value == "C.vars.leaf__env_tag"
    // vars.yml keys in order == ["parent_var", "leaf__env_tag"]; parsers.yml keys == ["leaf__p1"]
    assert_eq!(v, VendoredDep{ alias:"leaf".into(), pipelines: set(["normalize","tag"]), lookups: set(["hosts.csv"]) });
    // exactly one diag: UnknownDepFile for "default/weird.yml"
}
#[test] fn pipeline_collision_is_error_and_parent_kept()
    // out pre-has default/pipelines/leaf__tag/conf.yml = b"PARENT" → Collision diag; bytes still b"PARENT"
#[test] fn var_collision_is_error()      // parent vars.yml has key leaf__env_tag → Collision; parent value kept
#[test] fn invalid_dep_yaml_reports_file() // dep tag/conf.yml = "functions: [" → YamlInvalid, file Some("default/pipelines/tag/conf.yml")
```
- [ ] **Step 2: Run `cargo test vendor`.** Expected: FAIL.
- [ ] **Step 3: Implement `vendor`.**
- [ ] **Step 4: Run `cargo test vendor`.** Expected: 4 passed.
- [ ] **Step 5: Commit** — `feat: vendor dependency packs under alias namespace`

---

### Task 6: Parent reference resolution

**Files:**
- Create: `src/resolve.rs` (unit tests inline)

**Interfaces:**
- Consumes: `VendoredDep`, `PackTree`, `yaml`, `Diagnostics`, `include::splice_includes` (Task 7; until then, call nothing; Task 7 adds the call).
- Produces:
```rust
pub struct DepIndex { /* BTreeMap<alias, VendoredDep> */ }
impl DepIndex {
  pub fn new(deps: Vec<VendoredDep>) -> Self;
  /// "@a/x" → Ok(Some(("a","x"))); not starting with '@' → Ok(None); "@a", "@/x", "@a/" → Err(MalformedRef)
  pub fn parse_ref(s: &str) -> Result<Option<(&str, &str)>, Code>;
  pub fn pipeline(&self, alias: &str, id: &str) -> Result<String, Code>;  // Ok("a__x") | UnknownAlias | UnknownPipeline
  pub fn lookup(&self, alias: &str, file: &str) -> Result<String, Code>;  // Ok("a__f") | UnknownAlias | UnknownLookup
}
/// For each path in `parent_paths` that is a pipeline conf or ROUTES: parse, splice includes (Task 7),
/// rewrite @-refs in Chain processor / Lookup file / route `pipeline`, and re-serialise ONLY if changed.
pub fn resolve_parent(out: &mut PackTree, parent_paths: &BTreeSet<String>, index: &DepIndex, diags: &mut Diagnostics);
```

- [ ] **Step 1: Write failing tests.** The index holds leaf with pipelines `{normalize, tag}` and lookups `{hosts.csv}`.
```rust
#[test] fn rewrites_chain_lookup_and_route()
    // main conf: chain "@leaf/normalize", lookup "@leaf/hosts.csv", chain "local"
    // route.yml: routes [{pipeline: "@leaf/tag"}, {pipeline: main}]   (shape per notes)
    // → "leaf__normalize", "leaf__hosts.csv", "local"; routes "leaf__tag", "main"; no diags
#[test] fn untouched_parent_file_is_byte_identical()
    // other/conf.yml = "# keep me\nfunctions:   []\n" → bytes identical after resolve_parent
#[test] fn all_errors_listed()
    // chain "@nope/x", chain "@leaf/missing", lookup "@leaf/missing.csv" → codes [UnknownAlias, UnknownPipeline, UnknownLookup]
#[test] fn malformed_refs_are_errors()
    // chain processors "@leaf", "@/x", "@leaf/" → three MalformedRef
#[test] fn invalid_parent_yaml_reports_file()
    // main conf "functions: [" → YamlInvalid with file Some("default/pipelines/main/conf.yml")
```
- [ ] **Step 2: Run `cargo test resolve`.** Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run `cargo test resolve`.** Expected: 5 passed.
- [ ] **Step 5: Commit** — `feat: resolve parent @alias references`

---

### Task 7: `@include` splicing

**Files:**
- Create: `src/include.rs` (unit tests inline)
- Modify: `src/resolve.rs` (call `splice_includes` before the ref rewriting in `resolve_parent`)

**Interfaces:**
- Consumes: `DepIndex`, `PackTree`, `yaml`, `Diagnostics`.
- Produces:
```rust
pub const PLACEHOLDER_ID: &str = "@include";
/// Replaces every `@include` in conf.functions. Returns true if conf changed.
pub fn splice_includes(conf: &mut serde_yaml_ng::Value, file: &str, index: &DepIndex, out: &PackTree, diags: &mut Diagnostics) -> bool;
```
Rules, with `n` = the placeholder's 0-based index among *all* `@include` entries in that pipeline:
- `disabled: true` → removed.
- `final: true` → `IncludeFinal`.
- Missing `conf.from` or `conf.pipeline` → `MalformedRef`.
- Filter absent or exactly `"true"` → functions spliced with their filters unchanged.
- Otherwise:
  - first emit `{id: eval, filter: "true", conf: {add: [{name: "__crblpacker_inc_<n>", value: "!!(<filter>)"}]}}`, plus the placeholder's `groupId` if it has one;
  - then each spliced function gets filter `__crblpacker_inc_<n> && (<fn filter, or true>)`.
- Spliced function group IDs become `<vendored id>__<gid>`, and their group definitions are appended to the parent's `groups`, created if missing, once per pipeline.
- If a group ID already exists in the parent → `Collision`.
- A spliced function with no `groupId` gets the placeholder's `groupId`, if any.

- [ ] **Step 1: Write failing tests.** The out tree holds `leaf__normalize/conf.yml`:
```yaml
groups: {g1: {name: Enrich}}
functions:
  - {id: eval, filter: "true", conf: {add: [{name: a, value: "1"}]}}
  - {id: lookup, filter: "x>1", groupId: g1, conf: {file: leaf__hosts.csv}}
```
The parent conf:
```yaml
groups: {pg: {name: Parent}}
functions:
  - {id: eval, conf: {add: [{name: before, value: "1"}]}}
  - {id: "@include", conf: {from: leaf, pipeline: normalize}}
  - {id: "@include", disabled: true, conf: {from: leaf, pipeline: normalize}}
  - {id: "@include", filter: "hostname!=null", groupId: pg, conf: {from: leaf, pipeline: normalize}}
```
```rust
#[test] fn splices_per_rules() {
    assert!(splice_includes(&mut conf, "f", &index, &out, &mut d));
    // functions.len() == 6
    // [1] eval a, filter "true", no groupId     [2] lookup, filter "x>1", groupId "leaf__normalize__g1"
    // [3] eval, filter "true", groupId "pg", conf.add[0] == {name: "__crblpacker_inc_2", value: "!!(hostname!=null)"}
    // [4] eval a, filter "__crblpacker_inc_2 && (true)", groupId "pg"
    // [5] lookup, filter "__crblpacker_inc_2 && (x>1)", groupId "leaf__normalize__g1"
    // groups keys == ["pg", "leaf__normalize__g1"]; groups.leaf__normalize__g1.name == "Enrich"; d empty
}
#[test] fn include_final_is_error()            // placeholder final: true → IncludeFinal
#[test] fn include_missing_from_is_malformed() // conf: {pipeline: normalize} → MalformedRef
#[test] fn include_unknown_pipeline()          // pipeline: nope → UnknownPipeline
#[test] fn include_group_collision()           // parent groups already has leaf__normalize__g1 → Collision
#[test] fn resolve_parent_splices()            // in resolve.rs: parent conf with one @include → output conf has no "@include"
```
- [ ] **Step 2: Run `cargo test include`.** Expected: FAIL.
- [ ] **Step 3: Implement `splice_includes` and wire it into `resolve_parent`.**
- [ ] **Step 4: Run `cargo test`.** Expected: all pass.
- [ ] **Step 5: Commit** — `feat: @include splicing equivalent to chain`

---

### Task 8: Build orchestration

**Files:**
- Create: `src/build.rs`, `tests/build.rs`
- Modify: `src/lib.rs` (`pub use build::{build_pack, BuildResult};`)

**Interfaces:**
- Consumes: everything above.
- Produces:
```rust
pub struct BuildResult { pub tree: PackTree, pub diags: Diagnostics }
/// Never panics on bad input. `tree` is meaningful only when !diags.has_errors().
pub fn build_pack(src: &Path) -> BuildResult;
```
Algorithm:
1. Run `build_inner(src, stack: &mut Vec<PathBuf>)`.
2. Canonicalise `src`; if it's already in `stack` → `DepCycle`, with the message showing the chain of paths.
3. Load the tree. With no manifest, return it unchanged.
4. Otherwise, for each dep:
   - a missing path → `DepNotFound`;
   - a dir with a manifest → recurse;
   - anything else → `PackTree::load`, where `TreeError::Invalid` becomes `DepInvalid`.
   A dependency's diagnostics have their message prefixed `[dep <alias>] `.
5. Set `out` = parent tree minus `MANIFEST`, and record `parent_paths`.
6. Vendor each dep in alias order.
7. Run `resolve_parent`.
8. Leftover check: any pipeline conf or route value in `out` still holding `@include` or a string starting with `@` in a catalogue site → `LeftoverRef`.

- [ ] **Step 1: Write failing tests in `tests/build.rs`.** Use a helper `write(dir, &[(path, content)])`, with tempdir packs built from the Task 5/6 shapes.
```rust
#[test] fn no_manifest_passes_through()     // result.tree == PackTree::from_dir(src); no diags
#[test] fn builds_dir_dependency()          // parent manifest leaf → dep dir; tree has leaf__normalize, no crbl-packer.yml; no errors
#[test] fn nested_prefixes()                // parent→mid→leaf: contains "default/pipelines/mid__leaf__tag/conf.yml" and "data/lookups/mid__leaf__hosts.csv"
#[test] fn dep_cycle_detected()             // a→b→a: has DepCycle, returns (no stack overflow)
#[test] fn missing_dep_reports_path()       // path ../nope → DepNotFound, message contains "nope"
#[test] fn corrupt_crbl_dep_reports_path()  // dep file bad.crbl = b"junk" → DepInvalid, message contains "bad.crbl"
#[test] fn leftover_ref_in_manifestless_dep() // dep dir (no manifest) whose pipeline has @include → LeftoverRef
#[test] fn crbl_dependency()                // manifest ref: <abs path to tests/fixtures/reference/reference.crbl> → contains pipeline_conf("ref__outer"), no errors
```
- [ ] **Step 2: Run `cargo test --test build`.** Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run `cargo test --test build`.** Expected: 8 passed.
- [ ] **Step 5: Commit** — `feat: build orchestration with recursive deps`

---

### Task 9: CLI

**Files:**
- Modify: `src/main.rs`
- Create: `tests/cli.rs`, `README.md`

**Interfaces:**
- Consumes: `build_pack`, `BuildResult`, `PackTree::{write_crbl, write_dir}`, `Diagnostics::sorted_lines`.
- Produces: the `crbl-packer` binary:
  - `build <SRC> -o <OUT> [--out-dir <DIR>] [--deny-warnings]`
  - `check <SRC> [--deny-warnings]`

  Behaviour:
  - All diagnostics print to stderr, one per line, sorted.
  - Exit 1 if there are errors, or warnings with `--deny-warnings`. Otherwise exit 0. Clap usage errors exit 2.
  - Nothing is written unless the exit code is 0.
  - On success, `build` prints `wrote <OUT>` to stdout.

- [ ] **Step 1: Write failing tests (`assert_cmd`, tempdir packs)**
```rust
#[test] fn build_writes_crbl()                 // exit 0; OUT exists; PackTree::from_crbl(OUT) ok; stdout contains "wrote"
#[test] fn build_out_dir_writes_tree()          // --out-dir D → D/default/pipelines/leaf__normalize/conf.yml exists
#[test] fn check_writes_nothing()               // exit 0; tempdir has no new files
#[test] fn errors_exit_1_and_list_all()         // parent with @nope/x and @leaf/missing → exit 1; stderr has 2 lines starting "error["
#[test] fn failed_build_keeps_existing_output() // OUT pre-written "OLD"; failing build → OUT content still "OLD"
#[test] fn deny_warnings()                      // dep with eval value "'hosts.csv'": exit 0 without flag, stderr contains "warning[unrewritten-name]"; exit 1 with flag; OUT not written with flag
```
- [ ] **Step 2: Run `cargo test --test cli`.** Expected: FAIL.
- [ ] **Step 3: Implement `main.rs` (clap derive, anyhow for IO errors).**
- [ ] **Step 4: Run `cargo test --test cli`.** Expected: 6 passed.
- [ ] **Step 5: Write `README.md`.** Cover: what it does, the manifest, the three reference forms with examples copied from the spec's Parent references section, the CLI, the diagnostic codes table (from `Code::as_str`), and how to run the golden and e2e tests.
- [ ] **Step 6: Commit** — `feat: crbl-packer CLI`

---

### Task 10: Sample projects and golden tests

**Files:**
- Create: `tests/golden.rs`, plus fixtures:
  - `tests/fixtures/packs/leaf-basic/`, `tests/fixtures/packs/mid/`
  - `tests/fixtures/cases/{parent-chain,parent-inline,nested,crbl-dep,err-collision,err-unresolved,err-cycle,err-include-final,warn-expr}/`

**Interfaces:**
- Consumes: `build_pack`, `PackTree`, `Diagnostics::sorted_lines`.
- Produces: fixture packs that Task 11 builds and runs in Cribl. All file shapes follow `docs/cribl-format-notes.md`.

Fixture content (exact):
- **`packs/leaf-basic`** (no manifest):
  - `package.json` with name `leaf-basic`, version `0.1.0`;
  - `route.yml` sending everything to `normalize`;
  - `normalize`:
    - group `g1` (name `Enrich`);
    - Eval `normalized = true`;
    - Lookup on `hosts.csv`, matching `hostname` and outputting `owner`, in group `g1`;
    - Chain to `tag`;
  - `tag`: Eval `env = C.vars.env_tag`;
  - `data/lookups/hosts.csv`: `hostname,owner` / `web01,team-a` / `db01,team-b`;
  - `vars.yml`: `env_tag` = `'prod'`.
- **`packs/mid`**:
  - manifest `leaf: {path: ../leaf-basic}`;
  - pipeline `enrich`: Eval `mid = true`, then Chain `@leaf/normalize`;
  - `route.yml` → `enrich`.
- **`cases/parent-chain/src`**:
  - manifest `leaf: {path: ../../../packs/leaf-basic}`;
  - `route.yml`:
    - route `direct` (filter `sourcetype=='direct'`, pipeline `@leaf/tag`, final);
    - route `default` (filter `true`, pipeline `main`, final);
  - `main`:
    - Eval `stage = 'parent'`;
    - Chain `@leaf/normalize` with filter `hostname!=null`;
    - Lookup `@leaf/hosts.csv`, matching `hostname` and outputting `owner_parent`.
- **`cases/parent-inline/src`**: identical to `parent-chain`, except the Chain is replaced by `@include {from: leaf, pipeline: normalize}` with filter `hostname!=null`, followed by one extra `disabled: true` `@include`.
- **`cases/nested/src`**: manifest `mid: {path: ../../../packs/mid}`; `main` = Chain `@mid/enrich`; route → `main`.
- **`cases/crbl-dep/src`**: manifest `ref: {path: ../../../reference/reference.crbl}`; `main` = Chain `@ref/outer`; route → `main`.
- **`cases/err-collision/src`**: like `parent-chain`, plus a parent pipeline dir `leaf__tag`.
- **`cases/err-unresolved/src`**: leaf dep; `main` holds Chain `@leaf/nope`, Chain `@nope/x` and Lookup `@leaf/missing.csv`.
- **`cases/err-cycle/{src,b}`**: `src` manifest `b: {path: ../b}`; `b` manifest `src: {path: ../src}`.
- **`cases/err-include-final/src`**: leaf dep; `@include` with `final: true`.
- **`cases/warn-expr/{src,dep}`**:
  - `dep` has a lookup `hosts.csv` and a pipeline Eval `__note = 'see hosts.csv'`;
  - `src` chains `@dep/<that pipeline>`;
  - expected: builds, one `unrewritten-name` warning.

- [ ] **Step 1: Write the fixture files above.**
- [ ] **Step 2: Write `tests/golden.rs`.** It defines `fn run_case(name: &str)`:
  1. `build_pack(cases/<name>/src)`.
  2. Compare `diags.sorted_lines().join("\n")` with `expected/diagnostics.txt`. A missing file means "no diagnostics".
  3. If there are no errors, write the tree to a tempdir and compare it file-by-file with `expected/tree/`: same path set, same bytes, and on mismatch a `pretty_assertions` diff of the UTF-8 text.
  4. If there are no errors, assert that `to_crbl_bytes()` is identical across two `build_pack` calls.
  5. With `UPDATE_GOLDEN=1`, overwrite `expected/` instead of comparing.

  Add one `#[test]` per case via `macro_rules! golden { ($t:ident, $n:literal) => { #[test] fn $t() { run_case($n) } } }`, for all nine cases.
- [ ] **Step 3: Run `cargo test --test golden`.** Expected: FAIL, because `expected/` is missing.
- [ ] **Step 4: Run `UPDATE_GOLDEN=1 cargo test --test golden`, then review every generated file by hand.** Check against the spec:
  - `parent-chain`: `main` has `leaf__normalize` / `leaf__hosts.csv`; route `direct` → `leaf__tag`.
  - `parent-inline`: `main` has no `@include` and contains the `__crblpacker_inc_0` eval (the filtered placeholder is index 0, the disabled one index 1).
  - `nested` names start `mid__leaf__`.
  - Error cases list the expected codes: `collision`; `unknown-pipeline`, `unknown-alias` and `unknown-lookup`; `dep-cycle`; `include-final`.

  Fix code, not goldens, where they disagree.
- [ ] **Step 5: Run `cargo test`.** Expected: all pass.
- [ ] **Step 6: Commit** — `test: sample pack projects with golden outputs`

---

### Task 11: End-to-end harness against Dockerised Cribl

**Files:**
- Create: `tests/e2e.rs` (`#![cfg(feature = "e2e")]`), `tests/e2e/cribl.rs`, `tests/e2e/listener.rs`, `tests/e2e/compare.rs`
- Create: `tests/fixtures/cases/{parent-chain,parent-inline,nested}/e2e/{input.ndjson,expected.ndjson,ignore.txt}`
- Modify: `.github/workflows/ci.yml` (add the `e2e` job)

**Interfaces:**
- Consumes: `build_pack`, `PackTree::to_crbl_bytes`, the API endpoints recorded in `docs/cribl-format-notes.md` Q8, and `tests/e2e/CRIBL_IMAGE`.
- Produces:
```rust
// cribl.rs
pub struct Cribl { /* container, api base, token, http source host port */ }
impl Cribl {
  pub fn start() -> Cribl;  // testcontainers SyncRunner; image from CRIBL_IMAGE; expose 9000 + source port;
                            // with_host("host.docker.internal", Host::HostGateway); waits for /api/v1/health; logs in
  pub fn import_pack(&self, pack_id: &str, crbl: &[u8]) -> Result<(), String>;
  pub fn delete_pack(&self, pack_id: &str);
  pub fn route_to_pack(&self, pack_id: &str, webhook_url: &str); // idempotent: ensures source "e2e_in" + webhook "e2e_out" (ndjson), sets the single route → pack
  pub fn send(&self, ndjson: &str);                               // POST to the HTTP source's bulk endpoint
}
// listener.rs
pub struct Listener { /* tiny_http server on 0.0.0.0:<random>, events: Arc<Mutex<Vec<serde_json::Value>>> */ }
impl Listener {
  pub fn start() -> Listener;
  pub fn container_url(&self) -> String;                 // "http://host.docker.internal:<port>/"
  pub fn clear(&self);
  pub fn wait_for(&self, n: usize, timeout: Duration) -> Vec<serde_json::Value>;
}
// compare.rs
pub const DEFAULT_IGNORE: &[&str] = &["_time", "cribl", "cribl_*", "__*", "host", "_raw"];
pub fn compare(actual: &[Value], expected: &[Value], ignore: &[String]) -> Result<(), String>;
  // strip ignored keys (trailing * = prefix), sort both by canonical JSON, diff
```

- [ ] **Step 1: Write `tests/e2e/compare.rs` with unit tests.** These run in the e2e test binary.
```rust
#[test] fn compare_ignores_order_and_volatile() // [{a:1,_time:5},{a:2}] vs [{a:2},{a:1}] → Ok
#[test] fn compare_reports_diff()               // [{a:1}] vs [{a:2}] → Err containing "a"
#[test] fn ignore_prefix_glob()                 // key "cribl_pipe" ignored by "cribl_*"
```
- [ ] **Step 2: Write the e2e fixtures.** `input.ndjson` is identical for `parent-chain` and `parent-inline`:
```
{"hostname":"web01","sourcetype":"fw"}
{"hostname":"db01","sourcetype":"fw"}
{"hostname":"unknown","sourcetype":"fw"}
{"sourcetype":"fw"}
{"hostname":"web01","sourcetype":"direct"}
```
  Write `expected.ndjson` by hand from the fixture logic. For example, line 1 becomes `{"hostname":"web01","sourcetype":"fw","stage":"parent","normalized":true,"owner":"team-a","env":"prod","owner_parent":"team-a"}`. Line 4 has no `hostname`, so the chain is skipped and it gets only `stage`. Line 5 goes through the direct route and gets only `env`. `parent-inline/e2e/expected.ndjson` must be byte-identical to `parent-chain`'s. `nested` uses the same input; its expectation follows its own pipeline (`mid: true`, then leaf's `normalized`/`owner`/`env`; no `stage`/`owner_parent`). `ignore.txt` is empty unless step 5 shows a field that needs it.

- [ ] **Step 3: Write `tests/e2e.rs`.** It has a single `#[test] fn e2e()` so all scenarios run sequentially against one container. In order:
  1. `Cribl::start()` and `Listener::start()`.
  2. **Behaviour scenarios** — for each of `parent-chain`, `parent-inline` and `nested`:
     - `build_pack` and assert no errors;
     - `import_pack(<case>, bytes)`, then `route_to_pack`;
     - `listener.clear()`, then `send(input)`;
     - `wait_for(expected.len(), 30s)` and `compare`;
     - assert no output event has a key starting with `__crblpacker`;
     - `delete_pack`.
  3. **Import-only** — for every other case with no expected errors (`crbl-dep`, `warn-expr`): build, then `import_pack`.
  4. Collect failures per scenario and `panic!` once at the end, listing them all.

- [ ] **Step 4: Run `cargo test --features e2e --test e2e -- --nocapture`.** Expected: compile OK; the compare unit tests pass; `e2e` runs.
- [ ] **Step 5: Make `e2e` pass.** A mismatch means one of three things: the fixture's hand-written expectation is wrong (fix the expectation, and say why in the commit message), the code is wrong (fix the code), or a spec assumption is wrong (stop and raise it with the user — especially if `parent-chain` ≠ `parent-inline`).
- [ ] **Step 6: Add the CI job.** In `.github/workflows/ci.yml`, add job `e2e` on ubuntu-latest, `needs: test`, running `cargo test --features e2e --test e2e -- --nocapture`. Docker is available on the GitHub runners.
- [ ] **Step 7: Commit** — `test: end-to-end harness against Dockerised Cribl`

---

## Self-review notes

- **Spec coverage:**
  - CLI → T9; manifest → T3; namespacing + table → T5; catalogue → T4;
  - chain/lookup/route refs → T6; include rules → T7; validation list → T5–T8;
  - deterministic output → T2/T10; sample projects + goldens → T10;
  - Docker ground truth → T1; CI import + e2e harness → T11; pinned image → T1.
- **Covered differently from the spec:** import-only for every fixture is in T11. The e2e `final`-in-chain confirmation is in T1, Q7.
- **Deviations from spec (noted in Global Constraints calls):** `err-cycle` is a manifest cycle; `crbl-dep` uses the real export; the unrewritten-name warning covers lookups only; `include-final` is a new error.
