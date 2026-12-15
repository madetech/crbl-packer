# Schema Fuzz Suite Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A seeded fuzz suite that runs generated pipeline functions and route tables through the pinned real Cribl and fails when Cribl's runtime rejects something `schema::check_tree` does not warn about; plus the check fixes it finds.

**Architecture:** Pure, Docker-free test modules under `tests/fuzz/` (PRNG, schema-driven generator and mutator, batch-pack assembly, preview oracle, corpus), shared by three test crates: `tests/fuzz_unit.rs` (unit tests of those modules), `tests/fuzz_replay.rs` (replays `tests/fixtures/fuzz/*.yml`, plain `cargo test`), and `tests/fuzz.rs` (behind the `e2e` feature: drives a real Cribl via `tests/e2e/cribl.rs`). Misses become corpus files and fixes in `src/schema.rs`.

**Tech Stack:** Rust 2024, serde_json, serde_yaml_ng, sha2, regex (all existing), testcontainers via the existing e2e harness.

**Spec:** `docs/superpowers/specs/2026-12-15-schema-fuzz-design.md`

## Global Constraints

- No new dependencies (normal or dev). The PRNG is hand-written (SplitMix64).
- Oracle, per pipeline case: **Rejected** = a preview stderr line with `"level":"error"`, `"message":"failed to load function"`, `"channel":"pipe:<case pipeline id>"`. Route case: **Rejected** = an error line whose `channel` is `pipelineMgr` or `commands:pipeline`. Otherwise **Accepted**. A missing marker event is never a rejection.
- Rule: Rejected ⇒ at least one `schema-mismatch` diag on that case's file. Warned-but-Accepted is counted and printed, never fails.
- Batch health: the control case `fz_target` must reach the output in every pipeline batch; if not, the run fails with an infrastructure error, not with misses.
- Names: case pipelines `fz_<n>` (n unique across the whole run), control pipeline `fz_target`, event routing field `fz_case` (never `case`: JS reserved word), marker field `fz_reached` with value `'<pipeline id>'`.
- Generated strings come only from the pool `"a"`, `"true"`, `"'x'"`, `"1"`, a value satisfying the field's `pattern`, or an entry of `KNOWN_GOOD_STRINGS`; mutations never edit string text except to break a `pattern` or leave an `enum`. Function `disabled` and `final` are never generated. Route `filter` and `pipeline` of the generated route are fixed.
- Environment variables: `CRBL_FUZZ_SEED` (u64, default `0x5eed_c0de`), `CRBL_FUZZ_CASES` (pipeline cases, default `600`), `CRBL_FUZZ_ROUTE_CASES` (default `30`). Batch size `100`.
- Corpus: `tests/fixtures/fuzz/<function id | routes>-<first 8 hex of sha256 of the case's canonical JSON>.yml`, YAML keys `cribl`, `kind` (`pipeline` | `routes`), `reason`, `case`.
- `ENVIRONMENT_DEPENDENT: &[(&str /*function id*/, &str /*reason*/, &str /*error text substring*/)]` in `tests/fuzz.rs`; a rejection is excused only if both id and substring match. No other allowlist.
- Bad JS and the small languages (regex, grok, Handlebars, time formats, timezones, delimiters) are out of scope; README says they are not checked.
- Everything deterministic from the seed; a failure prints seed, case id, the case YAML and Cribl's reason.

## Review Focus

1. A generator baseline that our own check warns on (a generator bug) would hide misses for that type; every function type's baselines must pass `check_tree` cleanly. (Task 1 test `baselines_pass_the_check_for_every_function_type`.)
2. Error lines in preview stderr for pipelines that are not in the current batch (Cribl may replay load errors) must not be attributed to this batch's cases. (Task 3 test `errors_for_other_pipelines_are_ignored`.)
3. A preview that returns no control event (timeout, overload) must fail as infrastructure, never as a wave of misses. (Task 3 test `missing_control_is_an_infrastructure_error`.)
4. The same miss found twice must write one corpus file, not two. (Task 2 test `writing_the_same_case_twice_gives_one_file`.)
5. An `ENVIRONMENT_DEPENDENT` entry must not excuse a different error of the same function. (Task 4 test `environment_entry_needs_matching_error_text`.)

---

### Task 1: PRNG, schema model, generator and mutator

**Files:**
- Create: `tests/fuzz/rng.rs`, `tests/fuzz/gen.rs`
- Create: `tests/fuzz_unit.rs` (includes `tests/fuzz/*.rs` via `#[path]`, `#![allow(dead_code)]` in each shared module)
- Modify: `src/schema.rs`: make `pattern_matches(p: &str, text: &str) -> Option<bool>` `pub` (doc comment unchanged)

**Interfaces:**
- Produces (`tests/fuzz/rng.rs`): `pub struct Rng`; `Rng::new(seed: u64) -> Rng`; `fn next_u64(&mut self) -> u64` (SplitMix64); `fn below(&mut self, n: usize) -> usize`; `fn chance(&mut self, num: u32, den: u32) -> bool`; `fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T`.
- Produces (`tests/fuzz/gen.rs`):
  - `pub struct Schema` with `Schema::load() -> Schema` (reads `schema/cribl.json`), `fn function_ids(&self) -> Vec<String>` (the `id` enum of each `PipelineFunctionConf.oneOf` branch, sorted), `fn function_schema(&self, id: &str) -> &Value`, `fn route_schema(&self) -> &Value` (`RouteConf`).
  - `pub struct Site { pub pointer: String, pub schema: Value }` (JSON pointer into the generated value; `schema` is the resolved schema at that place, `$ref`/`allOf` merged).
  - `pub struct Generated { pub value: Value, pub sites: Vec<Site> }`.
  - `pub fn baseline(s: &Schema, root: &Value, rng: &mut Rng) -> Generated` (valid by schema; for a function, `id` set; `disabled`/`final` omitted).
  - `pub enum Mutation { RemoveRequired, AddUnknownKey, WrongType, Null, OutsideEnum, OutOfRange, BreakPattern, UnderMinItems, UnknownFunctionId }` with `Mutation::ALL: [Mutation; 9]`.
  - `pub fn mutate(g: &Generated, m: Mutation, rng: &mut Rng) -> Option<(Value, String)>`: the mutated value and a one-line description (`"removed required conf.processor"`); `None` when no site applies.
  - `pub const KNOWN_GOOD_STRINGS: &[(&str /*function id*/, &str /*pointer*/, &str /*value*/)]` (starts empty; Task 5 fills it).
  - `pub const PATTERN_VALUES: &[(&str /*pattern*/, &str /*valid*/, &str /*invalid*/)]`: one row per distinct `pattern` in `schema/cribl.json`.

- [ ] **Step 1: Write the failing tests in `tests/fuzz_unit.rs`**

```rust
#[test] fn same_seed_same_sequence() { /* Rng::new(7) twice: first 100 next_u64 equal; Rng::new(8) differs */ }
#[test] fn every_function_type_is_known() { /* Schema::load().function_ids().len() == 73, contains "eval", "serde", "chain" */ }
#[test] fn baselines_pass_the_check_for_every_function_type() {
    // For each id, 5 seeds: put baseline(..).value as the only function of
    // default/pipelines/fz_0/conf.yml in a PackTree (plus a marker eval) and run
    // crbl_packer::schema::check_tree; assert no diag at all.
}
#[test] fn baselines_never_set_disabled_or_final() { /* over all ids and 5 seeds */ }
#[test] fn generated_strings_come_from_the_pool() {
    // every string leaf not under an enum or pattern site is one of "a","true","'x'","1"
}
#[test] fn every_mutation_applies_somewhere() {
    // for each Mutation, some (id, seed) among the first 20 seeds gives Some(..)
}
#[test] fn remove_required_on_chain_removes_processor() {
    // baseline of "chain", mutate RemoveRequired until the description names conf.processor
    // (seeded loop, max 50); assert the value lacks /conf/processor
}
#[test] fn unknown_function_id_changes_only_id() { /* value equal except /id, new id not in function_ids() */ }
#[test] fn pattern_table_covers_every_schema_pattern() {
    // every distinct "pattern" in schema/cribl.json has a PATTERN_VALUES row with
    // crbl_packer::schema::pattern_matches(p, valid) == Some(true) and (p, invalid) == Some(false)
}
```

- [ ] **Step 2: Run and see them fail**

Run: `cargo test --test fuzz_unit`
Expected: compile errors for the missing modules, then (after empty stubs) assertion failures.

- [ ] **Step 3: Implement `tests/fuzz/rng.rs` and `tests/fuzz/gen.rs`**

`baseline` walks the schema: `$ref` resolve; `allOf` merge properties/required; `oneOf` pick a branch (if branches fix a key by `enum`, set it); objects: all `required` keys plus each optional key with chance 1/2, never `disabled`/`final` at function level; `enum` pick; `integer`/`number` within `minimum`/`maximum` (default 0..=100); arrays `minItems..=minItems+2`; `boolean` random; strings per Global Constraints. Record a `Site` for every object, array, string, number and enum place. `mutate` picks a random applicable site for the mutation kind.

- [ ] **Step 4: Run tests**

Run: `cargo test --test fuzz_unit`
Expected: PASS. Then `cargo test` all green, `cargo clippy --all-targets --all-features -- -D warnings` clean.

- [ ] **Step 5: Commit** `test(fuzz): seeded schema-driven generator and mutator`

### Task 2: Corpus format and replay

**Files:**
- Create: `tests/fuzz/corpus.rs`, `tests/fuzz_replay.rs`, `tests/fixtures/fuzz/parser-<hash>.yml`
- Modify: `tests/fuzz_unit.rs` (add corpus tests)

**Interfaces:**
- Produces: `pub enum Kind { Pipeline, Routes }`; `pub struct CorpusCase { pub cribl: String, pub kind: Kind, pub reason: String, pub case: Value }` (serde, `kind` lowercase); `pub fn file_name(c: &CorpusCase) -> String`; `pub fn write(dir: &Path, c: &CorpusCase) -> std::io::Result<PathBuf>` (idempotent); `pub fn read_all(dir: &Path) -> Vec<(PathBuf, CorpusCase)>` (sorted by path); `pub fn tree_for(c: &CorpusCase) -> PackTree` (pipeline: `case` + marker as `default/pipelines/fz_0/conf.yml`, plus a minimal route.yml; routes: `case` as `default/pipelines/route.yml` plus a `fz_target` pipeline); `pub fn file_of(c: &CorpusCase) -> &'static str`.

- [ ] **Step 1: Failing tests**

```rust
// tests/fuzz_unit.rs
#[test] fn corpus_round_trips() { /* write to tempdir, read_all, equal */ }
#[test] fn writing_the_same_case_twice_gives_one_file() { /* two writes, one file, same name */ }
#[test] fn file_name_is_function_id_and_hash() { /* {"id":"parser",...} -> "parser-<8 hex>.yml"; routes -> "routes-<8 hex>.yml" */ }
// tests/fuzz_replay.rs
#[test] fn every_corpus_case_gets_a_schema_warning() {
    // for each read_all("tests/fixtures/fuzz"): check_tree(tree_for(c)) has a SchemaMismatch on file_of(c);
    // on failure name the file and its reason
}
#[test] fn the_corpus_is_not_empty() { /* at least the seed file */ }
```

Seed file (found by probing on 4.21.0, docs/cribl-format-notes.md): `cribl: 4.21.0-5bbb9984`, `kind: pipeline`, `reason: "failed to load function: could not find function, id=parser"`, `case: {id: parser, conf: {}}`, named by `file_name`.

- [ ] **Step 2: Run, see them fail** — `cargo test --test fuzz_unit --test fuzz_replay`
- [ ] **Step 3: Implement `tests/fuzz/corpus.rs`, write the seed file with `write`**
- [ ] **Step 4: Run, see them pass; whole suite and clippy green**
- [ ] **Step 5: Commit** `test(fuzz): corpus format and Docker-free replay`

### Task 3: Batch packs, preview and oracle

**Files:**
- Create: `tests/fuzz/batch.rs`, `tests/fuzz/oracle.rs`
- Modify: `tests/e2e/cribl.rs` (add `preview`), `tests/fuzz_unit.rs`

**Interfaces:**
- Consumes: `Generated` values from Task 1.
- Produces (`batch.rs`): `pub struct Case { pub id: String, pub function: Value }`; `pub fn pipeline_pack(pack_id: &str, cases: &[Case]) -> PackTree` (package.json `name` = pack_id; `fz_target`; one `fz_<n>` per case = function + marker; route.yml: control route first, then one per case, `filter: "fz_case=='<id>'"`, `final: true`, `output: default`); `pub fn route_pack(pack_id: &str, routes: &Value) -> PackTree`; `pub fn valid_route_table(s: &Schema, rng: &mut Rng) -> Generated` (control route + one generated `RouteConf` with fixed `filter: "fz_case=='fz_route'"`, `pipeline: fz_target`); `pub fn events(ids: &[String]) -> Vec<Value>` (control first).
- Produces (`oracle.rs`): `pub struct Preview { pub events: Vec<Value>, pub errors: Vec<Value> }`; `pub fn parse_preview(body: &Value) -> Preview` (`items` → events; `stderr` split on `\n`, JSON lines with `level == "error"` → errors); `pub enum Verdict { Accepted, Rejected(String) }`; `pub fn pipeline_verdicts(p: &Preview, ids: &[String]) -> Result<BTreeMap<String, Verdict>, String>` (Err when the `fz_target` control event is missing); `pub fn route_verdict(p: &Preview) -> Verdict`.
- Produces (`cribl.rs`): `pub fn preview(&self, pack_id: &str, events: &[Value]) -> Result<Value, String>` (POST `/preview`, body `{"mode":"pipe","pipelineId":"pack:<id>","level":3,"sampleId":"","dropped":true,"cpuProfile":false,"memory":2048,"timeout":30000,"events":[...]}`).

- [ ] **Step 1: Failing tests** (`tests/fuzz_unit.rs`), using the preview shapes recorded on 2026-12-15:

```rust
#[test] fn pipeline_pack_routes_each_case_to_its_pipeline() { /* route.yml order: control, fz_0, fz_1; filters use fz_case */ }
#[test] fn pipeline_pack_passes_the_check_for_valid_cases() { /* two eval baselines -> check_tree: no diags */ }
#[test] fn a_failed_function_is_rejected_with_its_reason() {
    // stderr line {"level":"error","channel":"pipe:fz_1","message":"failed to load function","error":{"message":"could not find function, id=parser"}}
    // -> fz_1 Rejected("failed to load function: could not find function, id=parser"), fz_0 Accepted
}
#[test] fn errors_for_other_pipelines_are_ignored() { /* channel pipe:fz_99 not in ids -> all Accepted */ }
#[test] fn missing_control_is_an_infrastructure_error() { /* no event with fz_reached == 'fz_target' -> Err */ }
#[test] fn a_route_table_error_rejects_the_route_case() { /* channel pipelineMgr error -> Rejected */ }
```

- [ ] **Step 2: Run, see them fail** — `cargo test --test fuzz_unit`
- [ ] **Step 3: Implement `batch.rs`, `oracle.rs`, `Cribl::preview`**
- [ ] **Step 4: Run, see them pass**; `cargo test --features e2e --no-run` compiles the harness change; clippy clean.
- [ ] **Step 5: Commit** `test(fuzz): batch packs, preview call and runtime oracle`

### Task 4: The fuzz run, CI and docs

**Files:**
- Create: `tests/fuzz.rs` (`#![cfg(feature = "e2e")]`, `#[path]` to `tests/e2e/cribl.rs` and `tests/fuzz/*.rs`)
- Modify: `.github/workflows/ci.yml` (e2e job: after the e2e step, `cargo test --features e2e --test fuzz -- --nocapture`), `README.md` (Development: the fuzz suite, env vars, corpus workflow; Schema check: expression and small-language syntax are not checked)

**Interfaces:**
- Consumes: everything above.
- Produces: `fn fuzz()` test and the `ENVIRONMENT_DEPENDENT` table in `tests/fuzz.rs`; in `tests/fuzz/oracle.rs`: `pub fn excused<'a>(table: &'a [(&'a str, &'a str, &'a str)], id: &str, reason: &str) -> Option<&'a str>` (returns the entry's reason) and `pub fn warned(tree: &PackTree) -> BTreeSet<String>` (files with a `SchemaMismatch` from `check_tree`).

Run order: start `Cribl`; baselines first (2 per function type, then mutated cases to reach `CRBL_FUZZ_CASES`: each case is a random type's baseline mutated by a random `Mutation`, or unmutated with chance 1/4); batches of 100, pack id `fz-batch-<k>`, import, preview, verdicts, delete pack; then `CRBL_FUZZ_ROUTE_CASES` route cases, one pack each. For every Rejected case: excused → count; else if warned → count as caught; else miss → write corpus file, collect. Print a summary: cases, caught, misses, excused per function, extra warnings per function. Fail if any miss or infrastructure error, listing each miss (seed, id, mutation description, case YAML, reason).

- [ ] **Step 1: Failing test** in `tests/fuzz_unit.rs`:

```rust
#[test] fn environment_entry_needs_matching_error_text() {
    // table [("lookup","needs a lookup file","ENOENT")]: ("lookup","... ENOENT ...") excused; ("lookup","Cannot read properties") not; ("eval","ENOENT") not
}
```

- [ ] **Step 2: Run, see it fail; Step 3: implement `excused` and `tests/fuzz.rs`; Step 4: run**

Run: `cargo test --test fuzz_unit` → PASS. Run: `cargo test --features e2e --test fuzz -- --nocapture` (Docker running). Expected: the run completes and prints the summary. Misses are expected at this point; record the count in the task report. Do not fix them here.

- [ ] **Step 5: Commit** `test(fuzz): fuzz real Cribl against the schema check; run in CI` (CI will be red until Task 5 lands; the branch is not merged before then)

### Task 5: Triage and fix until the default seed passes

**Files:**
- Modify: `src/schema.rs` (overlays next to `DEFAULTED_ON_LOAD`, or validator logic), `tests/fuzz/gen.rs` (`KNOWN_GOOD_STRINGS`), `tests/fuzz.rs` (`ENVIRONMENT_DEPENDENT`), `tests/fixtures/fuzz/*.yml`, `tests/schema.rs`, `README.md`, `docs/cribl-format-notes.md`

For each miss from `cargo test --features e2e --test fuzz -- --nocapture`, one of three outcomes, each recorded in the commit message:

1. **Generator bug** (Cribl rejects a small-language value such as a time format, or a name the pack lacks): add a `KNOWN_GOOD_STRINGS` row; delete the corpus file it wrote.
2. **Environment-dependent** (needs something outside the pack): add an `ENVIRONMENT_DEPENDENT` row with the reason and the identifying error text; delete the corpus file.
3. **Check gap**: keep the corpus file (it is the failing test: `cargo test --test fuzz_replay` RED), fix `src/schema.rs` with an overlay or logic (new overlay const named for what it encodes, each entry with the observed Cribl behaviour in a comment), add a focused test in `tests/schema.rs`, see `fuzz_replay` GREEN.

- [ ] **Step 1:** run the fuzz suite, list misses.
- [ ] **Step 2:** triage and fix as above, committing per outcome group (`fix(schema): ...`, `test(fuzz): ...`).
- [ ] **Step 3:** repeat until the default seed has zero misses, then run it once more to confirm the same result (determinism).
- [ ] **Step 4:** document overlays and environment-dependent functions in `docs/cribl-format-notes.md` section 0; README Diagnostic/Schema text if behaviour changed.
- [ ] **Step 5:** `cargo test`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo fmt --check`, `cargo test --features e2e --test e2e`, `cargo test --features e2e --test fuzz` all green. Commit.
