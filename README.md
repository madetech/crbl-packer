# crbl-packer

Cribl packs cannot depend on other packs. `crbl-packer` is a preprocessor: a pack *source* declares
the packs it reuses, and the tool builds one flat, importable `.crbl` with the dependencies
vendored in, namespaced, and wired up. Builds are deterministic (same inputs, byte-identical
`.crbl`). Dependencies are local paths: a source directory or a `.crbl` file.

## Manifest

Put `crbl-packer.yml` at the root of the pack source:

```yaml
deps:
  common:
    path: ../common-pack      # directory or .crbl, relative to this file
```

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
crbl-packer build <SRC> -o <OUT> [--out-dir <DIR>] [--deny-warnings]
crbl-packer check <SRC> [--deny-warnings]
```

- `build` writes `<OUT>` atomically and prints `wrote <OUT>`. `--out-dir` also writes the expanded
  pack tree into `<DIR>` (existing files there are left alone).
- `<OUT>` and `<DIR>` must not be inside `<SRC>` (the next build would pack them): such a path is
  refused with exit 1 before anything is built or written.
- Dot-entries at any depth in a pack source (`.git/`, `.github/`, `.gitignore`, `.DS_Store`, ...)
  are ignored.
- `check` validates and writes nothing.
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
