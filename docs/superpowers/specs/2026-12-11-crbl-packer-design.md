# crbl-packer — design

Date: 2026-12-11
Status: approved 2026-12-11

## Intent

Cribl packs cannot depend on other packs. Inside a pack, the Chain function can only target
pipelines in that same pack. Teams with an internal library of packs end up copy-pasting
pipelines, lookups and vars between packs, which drifts.

`crbl-packer` is a Rust CLI preprocessor. A pack's *source* declares which other packs it reuses and
where; the tool generates a single flat, importable `.crbl` with the reused content vendored in,
namespaced, and wired up. Source is DRY; the generated `.crbl` is a build artifact that is packaged
and deployed like any other pack.

## Goals

- Declare reuse once, in a manifest at the pack source root.
- Reference a dependency's pipeline from a parent pipeline in two ways:
  - **chain**: a normal Chain function pointing at `@alias/pipeline` — rewritten to the vendored ID.
  - **inline**: an `@include` placeholder function — replaced by the dependency pipeline's functions.
- Vendor dependency content under a per-alias namespace so nothing collides, and rewrite references
  inside vendored content to match.
- Fail the build on anything ambiguous: unresolved references, name collisions, include cycles.
- Deterministic output: same inputs → byte-identical `.crbl` (stable CI diffs, cacheable).
- Sample pack projects in the repo that double as the integration test suite.

## Non-goals (v1)

- Fetching dependencies from git, HTTP or a registry. Deps are local paths. (HTTP `.crbl` deps were
  added later: see `2026-12-14-remote-deps-design.md`.)
- Version resolution or lockfiles.
- Deploying to Cribl (API upload). Output is a file; deployment is the caller's pipeline.
- Round-tripping: the generated pack is not meant to be edited in the Cribl UI and fed back.
- Parsing or validating JavaScript filter/expression semantics.

## Anti-goals (failure even if it "works")

- Output that Cribl refuses to import.
- Silently overwriting or shadowing a parent asset with a dependency asset (or vice versa).
- Non-reproducible builds.
- Rewriting parent config the user did not ask to change.
- Text-level templating of YAML (approach C) — indentation bugs, no reference checking.

## Constraints

- Rust.
- YAML is processed structurally (parse → transform → serialize). YAML comments are lost in output;
  accepted because output is generated.
- Pack layout assumed (from Cribl docs + community template, to be verified against a real export):
  ```
  package.json
  README.md
  default/
    pack.yml, vars.yml, parsers.yml, regexes.yml, schemas.yml, samples.yml, ...
    pipelines/
      route.yml
      <pipeline-id>/conf.yml
  data/
    lookups/<file>
    samples/<file>
  ```
  The tool must pass through unknown files untouched (parent) and must not guess at unknown
  files in dependencies (warn, copy with namespaced path only if the location is known).
- **No real export available yet (user).** Ground truth comes from Docker: the first build step
  runs the `cribl/cribl` image, creates a pack with pipelines, a lookup, vars, groups and a Chain
  via the REST API/UI, exports it, and commits that `.crbl` as the reference fixture. Layout
  assumptions above are corrected against it before anything else is built.
- **Import is proven in CI via Docker (user).** A smoke-test job starts `cribl/cribl`, imports every
  generated fixture `.crbl` through the REST API, and fails if Cribl rejects any. Also used to
  confirm `__`/nested IDs and `final`-in-chain behaviour. Pin the image tag; record it in the repo.

## Approaches considered

| | Approach | Trade-off |
|---|---|---|
| A | Manifest + Chain references only | Simplest; parent YAML stays valid Cribl; extra Chain hop (~10% perf per hop per Cribl docs), no inlining |
| **B** | **A + inline `@include` splicing** | **Chosen.** Flat pipelines when wanted, chain otherwise; tool must handle groups/filters/final when splicing |
| C | Text templating (minijinja/Tera) over whole source | Most flexible; brittle YAML, poor errors, no reference checking |

Picked **B** (by user). Structural, so references are checkable at build time; chain stays the
default, inline is available where the Chain hop or a flat pipeline matters.

## Design

### CLI

```
crbl-packer build <pack-src-dir> -o <out.crbl> [--out-dir <dir>]
crbl-packer check <pack-src-dir>          # resolve + validate, write nothing
```

- `build` writes the `.crbl`; `--out-dir` additionally writes the expanded tree (debugging, diffing).
- Exit non-zero with all errors listed (not just the first) on validation failure.
- Warnings to stderr; `--deny-warnings` makes them errors (for CI).

### Manifest — `crbl-packer.yml` at pack source root

```yaml
deps:
  common:                       # alias — becomes the namespace
    path: ../packs/common-parsing        # pack source dir...
  geo:
    path: ../vendor/cribl-geo-1.2.0.crbl # ...or a .crbl tarball
```

- `path` is relative to the manifest. Directory or `.crbl` (tar.gz) both accepted.
- A dependency that is a source dir with its own `crbl-packer.yml` is built first (recursive).
- Alias must match `[a-z0-9_-]+`, no `__`.
- The manifest itself is not copied into output.

### Namespacing

Every vendored asset from alias `A` gets prefix `A__`. For transitive deps the prefix nests:
`parent` uses `mid` which uses `leaf` → leaf's pipeline `x` becomes `mid__leaf__x`.

Assets vendored (all of each dependency's, not just referenced ones — see "Builder's calls"):

| Asset | Source location | Output |
|---|---|---|
| Pipelines | `default/pipelines/<id>/` | `default/pipelines/A__<id>/` |
| Lookups | `data/lookups/<f>` | `data/lookups/A__<f>` |
| Global vars | keys in `default/vars.yml` | keys `A__<key>` merged into parent's |
| Parsers, regexes, grok, schemas | keys in respective yml / dirs | keys `A__<key>` merged |
| Samples | `default/samples.yml` + `data/samples/` | prefixed, merged |

Not vendored: dependency `route.yml`, `package.json`, `README`, `pack.yml` metadata. Parent routes
and metadata are the output's.

Reference rewriting inside vendored content: the builder produces a reference catalogue — a table of
every known reference site (e.g. Chain `conf.processor`, Lookup function `conf.file`, Parser function
library reference, `C.Lookup('…')` / `C.vars.…` / `C.Schema('…')` in expression strings) and how
each is rewritten. Structured fields are rewritten exactly. Expression strings are rewritten by
pattern for the known `C.*` accessors; any other occurrence of a vendored asset name in a string
that wasn't rewritten produces a warning, never a silent miss.

### Parent references

**Chain** — in a parent pipeline:
```yaml
- id: chain
  conf:
    processor: "@common/normalize"
```
→ `processor: common__normalize`. Only `@alias/...` values are touched; plain IDs pass through.

**Inline** — placeholder function:
```yaml
- id: "@include"
  filter: sourcetype=='fw'
  conf:
    from: common
    pipeline: normalize
```
→ replaced in place by `common__normalize`'s function list (after that pipeline's own rewriting).
`@include` must behave the same as chaining the pipeline (same events out). Splicing rules:
- Placeholder `disabled: true` → removed, nothing spliced.
- Placeholder `filter` other than `true` → evaluated **once**: an Eval function is emitted first
  setting internal field `__crblpacker_inc_<host>__<n>` = `!!(<placeholder filter>)`, where `<host>`
  is the id of the pipeline being processed and `<n>` the placeholder's index; each spliced
  function's filter becomes `__e['__crblpacker_inc_<host>__<n>'] && (<fn filter>)`. Ids and
  aliases may contain `-`, so the Eval name is single-quoted (`'__crblpacker_inc_...'`) and the
  flag is read via `__e[...]`; Cribl silently sets nothing for an unquoted Eval name with `-`. Vendoring a dependency rewrites `__crblpacker_inc_` to
  `__crblpacker_inc_<alias>__` in every string of its pipeline confs, so the name always tracks the
  (unique) vendored pipeline id. Double-underscore fields are Cribl-internal and not sent to
  destinations. (Avoids re-evaluating the filter after spliced functions mutate fields it reads.)
  Note: the name was changed from `__crblpacker_inc_<n>` so it is unique pack-wide.
  Scalar filters are stringified (`false` → `"false"`); only an absent filter or `"true"` is
  unfiltered. The composed expressions put the inner filter on its own line (`!!(\n<f>\n)`,
  `&& (\n<f>\n)`) so a trailing `//` comment cannot swallow the closing paren.
- Function groups in the spliced pipeline → group IDs prefixed and added to the parent's `groups`.
  Placeholder `groupId`, if set, applies to spliced functions that have no group of their own.
- `final` flags are kept as-is. Per Cribl Chain docs, `final` inside a chained pipeline already
  stops processing (does not return to the parent), so this is equivalent. Builder confirms against
  a real Cribl instance.
- The spliced pipeline's own top-level settings (output, async timeout) are ignored; parent's win.
- `@include` may appear inside a dependency's pipelines (when the dep is a source dir); resolved
  recursively. Include cycles → error.

`@alias/...` references and `@include` are also valid in `route.yml`'s `pipeline` field (chain form
only).

**Lookups** — in a parent Lookup function (user: pipelines + lookups are the v1 parent-side scope):
```yaml
- id: lookup
  conf:
    file: "@common/hosts.csv"
```
→ `file: common__hosts.csv`, validated to exist in the vendored lookups. Parent references to a
dependency's vars, parsers, regexes, schemas or anything inside JS expressions are **out of scope
for v1**; those assets are still vendored (so dependency pipelines work), the parent just has no
checked syntax for them yet.

### Validation (all are errors unless noted)

- Unknown alias, unknown pipeline in a reference.
- Prefixed name collides with an existing parent name.
- Include cycle; dependency cycle in manifests.
- `@include` left in output (should be impossible — assertion).
- Unrewritten vendored-name occurrences in strings (warning).

### Output

- tar.gz, entries sorted by path, fixed mtime/uid/gid/mode, so builds are byte-reproducible.
- YAML serialized with stable key order (preserve source order where the parser allows it).
- Parent `package.json` copied verbatim (version untouched).

### Sample projects / tests

`tests/fixtures/` holds small hand-written pack sources; integration tests run `build` and compare
the expanded output tree against committed golden trees (`tests/fixtures/<case>/expected/`), plus
check the `.crbl` is a valid tarball with the expected entry list and is reproducible.

| Fixture | Exercises |
|---|---|
| `leaf-basic` | Dependency only: 2 pipelines (one chains the other), a lookup, vars |
| `parent-chain` | Chain `@leaf/...` reference; route referencing a vendored pipeline; `@leaf/<lookup>` in a Lookup function |
| `parent-inline` | `@include` with filter, groups, disabled placeholder |
| `nested` | parent → mid (source + manifest) → leaf; nested prefixes |
| `crbl-dep` | Dependency given as a `.crbl` tarball (generated in test setup from `leaf-basic`) |
| `err-collision` | Parent already has `leaf__x` → error |
| `err-unresolved` | `@leaf/nope` → error |
| `err-cycle` | Include cycle → error |
| `warn-expr` | Vendored lookup name in an unknown expression form → warning |

Golden updates via an env var (e.g. `UPDATE_GOLDEN=1`) so fixtures stay easy to maintain.

Two test tiers:
- `cargo test` — fast, no Docker: golden trees, error cases, reproducibility.
- **End-to-end harness (required, user)** — runs in CI, opt-in locally (`#[ignore]` / feature flag).

### End-to-end harness

Proves a built `.crbl` actually works in Cribl, not just that it imports.

Flow per scenario:
1. Build the fixture with `crbl-packer build` → `.crbl`.
2. Start pinned `cribl/cribl` (single instance) in Docker; wait for the API to be healthy.
3. Authenticate to the REST API; import the `.crbl` as a pack. Import failure = test failure.
4. Configure via API: an HTTP-based source (e.g. Cribl HTTP / raw HTTP), a Route sending that
   source's events to the pack, and a Webhook destination pointed at an HTTP listener run by the
   test harness itself. Commit/deploy config.
5. POST a fixture input file (`tests/fixtures/<case>/e2e/input.ndjson`) to the source.
6. Collect events at the listener until expected count or timeout.
7. Compare against `tests/fixtures/<case>/e2e/expected.ndjson` — order-insensitive, ignoring
   volatile fields (`_time` if generated, `cribl_*` metadata, host) via a per-case ignore list.

Scenarios (minimum):
- `parent-chain` — chained vendored pipeline + vendored lookup enrich events as expected.
- `parent-inline` — same input and expected output as `parent-chain` (proves `@include` ≡ chain).
- `nested` — transitive dependency works end-to-end.
- Every other successfully-built fixture: import-only check.

Builder's calls: harness library (e.g. testcontainers-rs vs docker compose + reqwest), exact
source/destination types, API endpoints (verified against the pinned version). Reuse one container
across scenarios where Cribl allows packs to be swapped cleanly; otherwise one per scenario.

## Builder's calls (made by Claude, open to correction)

- Vendor *all* of a dependency's assets, not just referenced ones. Simpler and safe; tree-shaking
  can come later.
- `__` as the namespace separator.
- `@include` equivalent to chain; placeholder filter evaluated once into an internal field.
- Crate choices (clap, a maintained serde YAML crate, tar + flate2, thiserror/anyhow, snapshot
  testing lib) — builder's call.
- Exact reference catalogue — builder enumerates it from Cribl function docs; must be a single
  table in code so it's easy to extend.

## Left to the builder

- Internal module structure, error types, YAML crate selection.
- How golden trees are diffed and reported.
