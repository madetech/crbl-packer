# Schema fuzz suite: design

Status: draft, builder-checked

## Intent

`crbl-packer build`/`check` warn (`schema-mismatch`) when a built pack's pipelines or route table
do not match Cribl's schema (`src/schema.rs`, `schema/cribl.json`). The user wants proof, against a
real Cribl, that the check misses nothing Cribl itself rejects. A fuzz suite generates many varied
pipeline functions and route tables, runs them through the pinned Cribl, and fails when Cribl
rejects something that our check lets through.

## What "Cribl rejects" means (the oracle)

The importer validates nothing (docs/cribl-format-notes.md section 0). The REST API validates more
than the runtime does. The user chose the runtime: what a deployed pack actually does. Observed on
4.21.0 (2026-12-15), with an imported pack and the preview endpoint:

- A function that cannot load is skipped. Cribl logs `"level":"error"`,
  `"message":"failed to load function"`, `"channel":"pipe:<pipeline id>"`, with the reason. The
  event still flows through the rest of the pipeline. Seen for: unknown function id, bad JS in
  `filter` or an Eval `value`, Chain without `conf.processor`, Lookup without `conf.file`.
- Loaded without error: an Eval `add` entry without `value`, `asyncFuncTimeout: soon`, a route
  without `name`/`final`.
- One bad JS route `filter` stops routing for the whole pack (`could not initialize pipeline mgr`).

So, per case:

- **Rejected** = a `failed to load function` error on channel `pipe:<case pipeline>` (pipeline
  cases), or a pipeline-manager or route error (route cases).
- **Accepted** = no such error.

*My call:* a missing marker event is **not** a rejection. A failed function is skipped and the event
still flows, so the log is the signal; and many valid inputs stop events on purpose (`drop`,
`aggregation`, `suppress`, `sampling`, `final: true`, a disabled route, a falsy route filter). The
marker serves only as a batch health check: the batch's control case (`fz_target`, whose route and
pipeline are fixed and valid) must arrive, else the batch is reported as an infrastructure failure
(the run fails with that message, not with misses).

The rule the suite enforces: **rejected ⇒ our check reports at least one `schema-mismatch` for
that case's file.** Our check warning on something Cribl accepts is allowed (the warning also
covers the API/Terraform, which are stricter). Those cases are counted and printed, not failed.

## Goals

- Find every kind of input the runtime rejects and our check misses, so the check can be fixed.
- Keep each found case as a permanent regression test that runs without Docker.
- Run in CI on every push with a fixed seed, in a bounded time; allow longer local runs.

## Non-goals

- JavaScript expressions. Bad JS is the pack developer's to catch with their own tests (user's
  decision). The generator only produces valid JS constants in string fields; the README states
  that expression syntax is not checked.
- Other small languages in string fields: regexes (Mask, Regex Extract, Regex Filter), grok
  patterns, Handlebars templates, time formats, timezones, delimiters. *My call*, by the same
  reasoning as JS: their syntax is the developer's to test. The generator puts known-good values in
  these fields (a table keyed by function and field), mutations never change their text, and the
  README lists them with JS as not checked.
- Checking that a function does the right thing to events. Only "does it load" and "does the
  event get through".
- Fuzzing the importer, `package.json`, lookups, vars or any file other than pipeline `conf.yml`
  and `route.yml`.
- Making the check catch everything the REST API rejects.

## Anti-goals

- A suite that fails on Cribl behaviour our check cannot know about from the file alone (a missing
  lookup file, a Redis server, a GeoIP database). Those are not schema problems. See calibration.
- Flaky failures. Everything is deterministic from the seed; a failure prints the seed and the case.
- New runtime dependencies in the shipped binary.

## Approach (chosen: A)

- **A. Seeded batch fuzzer plus a replayed corpus (chosen).** Generate cases from
  `schema/cribl.json`, about 100 per imported pack, run one event per case through preview, compare
  with `schema::check_tree`. Disagreements go to `tests/fixtures/fuzz/`, which plain `cargo test`
  replays. Fast (one import per batch) and keeps finding new cases.
- B. proptest: automatic shrinking, but one import per case (about 100 times slower). A case is
  already one function, so shrinking adds little. Not chosen.
- C. Recorded corpus only: fast, but stops finding new cases between Cribl upgrades. Not chosen
  (A includes its replay half).

The user accepted preview in place of a real destination: preview runs the same pipeline engine
and returns per-pipeline errors, so each case's verdict is attributable. The existing e2e suite
already covers source → pack → webhook.

## Design

### Where it lives

- `tests/fuzz.rs`, `#![cfg(feature = "e2e")]`, reusing `tests/e2e/cribl.rs` via `#[path]` (as
  `tests/e2e.rs` does). `Cribl` gains a `preview(pack_id, events) -> Result<Preview, String>`
  returning the output events and the parsed stderr error lines.
- The generator and the corpus format in a module shared by `tests/fuzz.rs` and the replay test
  (e.g. `tests/fuzz/gen.rs`, `tests/fuzz/corpus.rs`), so both read the same format.
- `tests/fuzz_replay.rs` (no feature gate): replays `tests/fixtures/fuzz/*.yml`.
- A small deterministic PRNG in test code (SplitMix64 or similar). No new dependency.

### Cases

A **pipeline case** is one pipeline `fz_<n>` in a batch pack:

```yaml
functions:
  - <the generated function>
  - id: eval            # the marker
    filter: "true"
    conf: {add: [{name: fz_reached, value: "'fz_<n>'"}]}
```

The batch pack also has a pipeline `fz_target` (marker only), a valid Chain target, and a route
table with one route per case: `filter: "fz_case=='fz_<n>'"`, `pipeline: fz_<n>`, `final: true`.
(Not `case`: it is a JS reserved word and breaks the route table.) One event per case:
`{"_raw": "x", "fz_case": "fz_<n>"}`.

A **route case** is a whole pack whose route table is generated (one route mutated) over the valid
pipeline `fz_target`; one pack and one event per route case.

### Generating valid functions

For a function type, build a valid instance from its `PipelineFunction<Name>` schema:

- Objects: every required key, plus each optional key with some probability.
- `oneOf`: pick a branch; when branches are chosen by a key (as functions by `id`), set that key.
- `enum`: pick a member. Numbers: within `minimum`/`maximum`, integers where `integer`.
- Arrays: between `minItems` and a small maximum.
- Strings: from a pool of values that are both plain strings and valid JS (`"true"`, `"'x'"`,
  `"1"`, `"a"`), a value that satisfies the field's `pattern` (a table keyed by the distinct
  patterns in the schema), a known-good value for the small-language fields above, or a
  known-good value for fields that name something in the pack (e.g. Chain `processor` →
  `fz_target`).
- Fields that would make results depend on event flow are pinned: function `disabled` and `final`
  are left out of generated functions (they are still subject to type mutations).

### Mutations

Each case is a valid function with zero or one mutation (zero gives baseline and false-positive
coverage). Mutations, each applied at a random reachable place:

- remove a required key; add an unknown key; replace a value with a value of another type
  (including `null`); a string outside an `enum`; a number outside `minimum`/`maximum`; a string
  that breaks the `pattern`; an empty array under `minItems`; an unknown function `id`.

Route mutations: the same set applied to one route of a valid route table, except the route
`filter`, which stays valid JS.

### Baselines and environment-dependent functions

Unmutated baselines are ordinary cases: a rejected baseline that we do not warn on is a miss, like
any other. This matters most for keys the schema marks optional but the runtime needs, which show
up as some baselines of a type loading and others not.

Some function types fail to load even when valid by schema, because they need something outside
the pack (a lookup file that exists, a Redis server, a database). *My call:* these are kept in a
hand-reviewed list in the test, `ENVIRONMENT_DEPENDENT`, each entry with the function id, the
reason, and the Cribl error text that identifies it. A rejection of a listed type whose error
matches the listed text is not a miss; it is counted in the summary. Nothing is skipped by
heuristic, so a real miss cannot hide. The first runs build the list; each entry is a reviewed
decision.

### The check under test

Each case's pipeline (or route table) goes into a `PackTree` and through `schema::check_tree`, the
same code `build` runs. A case is "warned" if any `schema-mismatch` names its file.

### Fixing misses

*My call:* this work includes fixing the check until the default seed passes. A miss is fixed in
the schema data the validator uses: by an overlay in `src/schema.rs` beside `DEFAULTED_ON_LOAD`
(for example, keys the runtime requires that the schema leaves optional), or by validator logic.
A miss that no file-level check can express (it depends on something outside the file) goes in
`ENVIRONMENT_DEPENDENT` with its reason instead. There is no other allowlist.

### Failure handling and the corpus

- A **miss** (rejected by Cribl, not warned) fails the run. The test prints the seed, the case and
  Cribl's error reason, and writes `tests/fixtures/fuzz/<function>-<short hash>.yml`:
  `cribl` (version), `kind` (pipeline | routes), `reason` (Cribl's error message), and `case` (the
  function or the route table). Writing happens on every run; the developer commits the files with
  the fix.
- `tests/fuzz_replay.rs` asserts that every corpus file gets at least one `schema-mismatch`. It
  runs in plain `cargo test`, without Docker.
- **Extra warnings** (warned, accepted by Cribl) are counted per function type and printed in the
  summary. They never fail the run.

### Configuration and CI

- `CRBL_FUZZ_SEED` (default: a fixed value in the test), `CRBL_FUZZ_CASES` (default sized for CI).
- CI's existing `e2e` job runs the fuzz test after the e2e test with the default seed and count. The
  default count keeps it under about 2 minutes on the CI runner.
- A changed `tests/e2e/CRIBL_IMAGE` and `schema/cribl.json` are re-fuzzed by the same run; corpus
  files record the Cribl version they were found on.

## What is left to the builder

- Exact batch size, case counts and probabilities; preview `timeout`/`memory` values.
- How the preview's stderr is parsed (it is newline-separated JSON, as observed).
- Module layout inside `tests/`.
- Corpus file naming beyond `<function>-<hash>.yml`.
