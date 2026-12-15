# crbl-packer

A Cribl pack cannot use a different pack. `crbl-packer` solves this problem.

You write a pack source that lists the packs that it uses. `crbl-packer` builds one `.crbl` file
that contains all of them. You import this file into Cribl.

- `crbl-packer` copies each dependency into the pack. It adds the prefix `<alias>__` to the names
  from the dependency.
- `crbl-packer` changes each reference to a dependency to use the prefixed name.
- The same input always gives the same `.crbl` file, byte for byte.

A dependency is one of these:

- A local pack directory or `.crbl` file.
- A remote `.crbl` file with a sha256 hash.

## Install

Each release has a `.tar.gz` file for these targets, and a `SHA256SUMS` file:

- `x86_64-unknown-linux-musl` (static)
- `aarch64-unknown-linux-musl` (static)
- `aarch64-apple-darwin`

To install on Linux, do these commands:

```
gh release download <tag> -R madetech/crbl-packer -p 'crbl-packer-*-x86_64-unknown-linux-musl.tar.gz' -p SHA256SUMS
sha256sum --ignore-missing -c SHA256SUMS
tar -xzf crbl-packer-*-x86_64-unknown-linux-musl.tar.gz
```

Apple does not notarise the macOS binary. To let macOS run it, do this command:

```
sh crbl-packer-<tag>-aarch64-apple-darwin/macos-adhoc-sign.sh
```

This script removes the quarantine flag and signs the binary ad hoc.

## Workspaces

A workspace is a repository that contains packs. In this example, the packs are in `src/`.
Terraform deploys the `.crbl` files from `dist/`.

```
repo/
  crbl-packer.yml        workspace root, written by init
  .gitignore             init adds dist/
  src/                   the packs directory (default: packs/)
    acme_firewall/       a pack: a directory with package.json
      package.json
      crbl-packer.yml    the dependencies of the pack, if it has dependencies
    acme_edr/
  dist/                  git-ignored, written by build
    acme_firewall.crbl
    acme_edr.crbl
```

A pack is a directory in the packs directory that contains a `package.json` file.

### Start a workspace

1. Go to the root of your repository.
2. Do this command: `crbl-packer init`

`init` writes `crbl-packer.yml` and adds `dist/` to `.gitignore`. It does not change your packs.

`init` uses the first packs directory from this list:

1. The directory that you give with `--packs <dir>`.
2. `packs/`, if it exists.
3. The one directory that contains packs.

If no directory contains packs, `init` makes an empty `packs/`. If more than one directory contains
packs, use `--packs <dir>`.

`init` does not run in a pack or in a directory below a workspace root.

The root `crbl-packer.yml` has only one setting, `packs`. If you do not set it, the value is `packs`.

```yaml
workspace:
  packs: src
```

### Workspace commands

You can do these commands from all directories in the workspace.

```
crbl-packer new acme_dns
crbl-packer add ocsf madetech/cribl-ocsf-mapping-github@v1.0.0 --pack acme_edr
crbl-packer build
```

| Command | What it does |
|---|---|
| `new <name>` | Makes an empty pack in the packs directory. |
| `build` | Builds all packs into `dist/<pack>.crbl`. |
| `check` | Validates all packs. It writes no files. |
| `add <alias> <owner>/<repo>[@<tag>]` | Adds a `.crbl` from a GitHub release as a dependency of a pack. |
| `remove <alias>` | Removes a dependency from a pack. |
| `realias <old> <new>` | Changes the alias of a dependency, and each reference to it in the pack. |
| `rename <old> <new>` | Changes the name of a pack. |
| `upgrade [<alias>]` | Changes dependencies to the newest release in their tag series. |

**`build`**

- If a pack has an error, `build` writes no files. `dist/` does not change.
- `build` deletes each other `.crbl` file in `dist/`. Thus, a deleted or renamed pack does not stay
  in `dist/`. `build --pack <name>` does not delete files.
- `dist/` must be a directory. `build` does not write through a symbolic link.

**`add`**

- If you do not give a tag, `add` uses the latest release of the repository.
- Some repositories publish more than one pack, each with a different tag series. For these
  repositories, give the tag.
- If the release has more than one `.crbl` file, use `--asset <name>` to select one.

**`remove`**

- If you remove the last dependency, `remove` writes `deps: {}`. You can use `add` again after this.
- `remove` does not change references to the alias. Use `check` to find them.

**`realias`**

- `realias` changes the alias in `crbl-packer.yml`, and these references in the files of the pack:
  `@<old>/` references, `from: <old>` in `@include` and names that start with `<old>__`.
- If the new alias contains `-`, `realias` changes `C.vars.<old>__x` to `C.vars['<new>__x']`.
- `realias` keeps comments and layout. If it cannot change a reference, it shows the file and
  writes no files.

**`rename`**

- `rename` moves the pack directory, and changes `name` in `package.json`. If `displayName` is the
  old name, `rename` changes it too.
- `rename` changes the `path` of each dependency on the pack in the other packs of the workspace.
- Cribl identifies a pack by its name. After you deploy the renamed pack, Cribl has a new pack.
  Remove the old pack from Cribl, and change the items that refer to it.
- If you do not use `--pack`, `build` deletes the old `.crbl` file from `dist/`.

**`upgrade`**

- A tag series is the tag without its version. For example, `alerts-v0.6.1` is in the series
  `alerts-`.
- `upgrade` does not use drafts or pre-releases.
- `upgrade` does not change `path` dependencies.
- If `upgrade` cannot upgrade a dependency, it shows an error. Then it continues with the other
  dependencies.

**Select a pack**

`build` and `check` use all packs, also when you are in a pack. To use one pack, add
`--pack <name>`.

`upgrade` uses the pack that contains the current directory. Outside a pack, it uses all packs. To
use one pack, add `--pack <name>`.

`add`, `remove` and `realias` use one pack:

1. The pack that you give with `--pack <name>`.
2. Or the pack that contains the current directory.
3. Or the only pack in the workspace.

**Schema check**

`build` and `check` compare each pipeline and the route table of the built pack with the schema of
Cribl 4.21.0 (`schema/cribl.json`). If a file does not match, they show the warning
`schema-mismatch`. Examples: an unknown function id, an unknown key, a missing required key or a
value of the wrong type.

- Cribl imports a pack that does not match. But its API and Terraform provider may not accept the
  same configuration. Thus, the check is a warning. To stop the build, use `--deny-warnings`.
- Put quotes around a value that Cribl keeps as a string. For example, write `filter: "true"`,
  not `filter: true`, and `value: "1"`, not `value: 1`.
- `crbl-packer` does not check functions that the pack defines in `default/functions/`.
- A route can leave out `name` and `final`. Cribl sets them when it loads the pack.
- The check also finds settings that stop Cribl 4.21 from loading a function, when the schema
  allows them. Examples: a Flatten without `fields`, a Lookup without `inFields`, and a Store with a
  `type` that is not `lookup`. `docs/cribl-format-notes.md` section 0 gives the full list.
- Cribl Stream cannot load the functions `join`, `union` and `window`. Only Cribl Search uses them.
  The check shows a warning for each of them.
- Cribl does not load a function with `disabled: true`. Thus, the check does not look for
  load problems in a disabled function. It still compares the function with the schema.
- The check does not look at expressions (JavaScript). It does not look at the syntax of small
  languages: regex, grok, Handlebars, aggregation expressions, time formats, timezones and
  delimiters.

The name in the `package.json` of a pack must be the same as its directory name. If it is not the
same, `build` shows the warning `pack-name-mismatch`. Cribl identifies an imported pack by this name.

## Manifest

The manifest of a pack is `crbl-packer.yml`, in the root of the pack source.

```yaml
deps:
  common:
    path: ../common_pack      # a directory or a .crbl file, relative to this file
  gh:
    url: https://github.com/madetech/cribl-ocsf-mapping-github/releases/download/v1.0.0/github-audit-ocsf-1.0.0.crbl
    sha256: <64 hex characters>
```

Each dependency has one `path` or one `url`. A `url` must have a `sha256`.

`add` writes `url` dependencies for you.

### Alias rules

- Use only lowercase letters, digits, `-` and `_`.
- Start and end with a letter or a digit.
- Do not use `__`.
- Use `_`, not `-`, to separate words. For example, use `github_ocsf`, not `github-ocsf`.

The alias becomes part of each vendored name, for example `github_ocsf__mode`. With `_`, the name
is a JavaScript identifier, and `C.vars.github_ocsf__mode` stays readable. With `-`,
`crbl-packer` must write `C.vars['github-ocsf__mode']`.

Pack names obey the same rules. `new` asks if you want to change `-` to `_`.

### Remote dependencies

- The URL must use `https`. `http` is permitted only for `localhost`, `127.0.0.1` and `::1`.
- `build` and `check` download the file one time and keep it in a cache.
- If the hash of the file is not the same as `sha256`, the build stops with an error.
- When the file is in the cache, the build does not use the network.

The cache is in `$CRBL_PACKER_CACHE`. If you do not set this variable, the cache is in
`~/.cache/crbl-packer` (Linux) or `~/Library/Caches/crbl-packer` (macOS).

To build without a network, put the `.crbl` file in your repository and use `path`.

## Reference a dependency

**Chain.** Use `@<alias>/<pipeline>` in a Chain function:

```yaml
- id: chain
  conf:
    processor: "@common/normalize"
```

`crbl-packer` changes the value to `common__normalize`. In `route.yml`, you can use the same form in
the `pipeline` field of a route.

**Inline.** Use the `@include` placeholder function:

```yaml
- id: "@include"
  filter: sourcetype=='fw'
  conf:
    from: common
    pipeline: normalize
```

`crbl-packer` replaces the placeholder with the functions of `common__normalize`. Each function runs
only if the placeholder filter is true. `crbl-packer` removes a disabled placeholder.

**Lookup.** Use `@<alias>/<file>` in a Lookup function:

```yaml
- id: lookup
  conf:
    file: "@common/hosts.csv"
```

`crbl-packer` changes the value to `common__hosts.csv`.

`crbl-packer` does not change references to vars, parsers, regexes or schemas of a dependency. It
does not change JavaScript expressions.

## CLI

```
crbl-packer init [--packs <DIR>]
crbl-packer new <NAME>
crbl-packer build [--pack <NAME>] [--deny-warnings]
crbl-packer check [--pack <NAME>] [--deny-warnings]
crbl-packer add <ALIAS> <OWNER>/<REPO>[@<TAG>] [--pack <NAME>] [--asset <NAME>]
crbl-packer remove <ALIAS> [--pack <NAME>]
crbl-packer realias <OLD> <NEW> [--pack <NAME>]
crbl-packer rename <OLD> <NEW>
crbl-packer upgrade [<ALIAS>] [--pack <NAME>]
crbl-packer build <SRC> -o <OUT> [--out-dir <DIR>] [--deny-warnings]
crbl-packer check <SRC> [--deny-warnings]
```

The last two commands build or check one pack. They do not need a workspace.

- `-o <OUT>` is the `.crbl` file to write.
- `--out-dir <DIR>` also writes the expanded pack into `<DIR>`.
- `<OUT>` and `<DIR>` must not be in `<SRC>`.

`crbl-packer` ignores files and directories whose names start with `.` in a pack source.

`add`, `remove` and `upgrade` edit the manifest as text. Comments and other entries do not change. If `crbl-packer`
cannot edit the `deps` section safely, it shows the entry for you to add.

`add` compares the downloaded file with each checksum that the release publishes. If one checksum
is different, `add` stops.

**Exit codes**

| Code | Meaning |
|---|---|
| 0 | Success. |
| 1 | An error, or a warning with `--deny-warnings`. `build` writes no files. |
| 2 | Incorrect usage. |

**Environment variables**

| Variable | Use |
|---|---|
| `CRBL_PACKER_CACHE` | The cache directory for remote dependencies. |
| `GITHUB_TOKEN` | A token for the GitHub API. It increases the rate limit. `crbl-packer` sends it only to the API. |
| `CRBL_PACKER_GITHUB_API` | The base URL of the GitHub API. |

`crbl-packer` does not support private repositories.

## Diagnostic codes

A diagnostic has this format: `error[code] file: message` or `warning[code] file: message`.

| Code | Severity | Meaning |
|---|---|---|
| `manifest-invalid` | error | The manifest has an incorrect shape or an unknown key, or its name is `crbl-packer.yaml`. |
| `invalid-alias` | error | The alias does not obey the alias rules. |
| `dep-not-found` | error | The dependency path does not exist. |
| `dep-invalid` | error | The dependency is not a pack directory or a `.crbl` file. |
| `dep-fetch-failed` | error | `crbl-packer` cannot download a `url` dependency. |
| `dep-checksum-mismatch` | error | The hash of a `url` dependency is not the same as its `sha256`. |
| `dep-cycle` | error | The dependencies make a cycle. |
| `unknown-alias` | error | A reference uses an alias that is not in the manifest. |
| `unknown-pipeline` | error | The pipeline is not in the dependency. |
| `unknown-lookup` | error | The lookup is not in the dependency. |
| `malformed-ref` | error | A reference or an `@include` is not correct. |
| `collision` | error | A name from a dependency is the same as a name in the pack. |
| `include-final` | error | An `@include` placeholder has `final: true`. |
| `leftover-ref` | error | The output contains a reference that `crbl-packer` did not change. |
| `yaml-invalid` | error | A YAML file is not valid. |
| `unrewritten-name` | warning | A name from a dependency is in a string that `crbl-packer` did not change. |
| `unknown-dep-file` | warning | `crbl-packer` did not copy a dependency file of an unknown type. |
| `pack-name-mismatch` | warning | The name in `package.json` is not the same as the pack directory name. |
| `schema-mismatch` | warning | A pipeline or the route table does not match the Cribl schema. |

## Development

```
cargo test                                     # unit, build, CLI and golden tests (no Docker)
UPDATE_GOLDEN=1 cargo test --test golden       # write the golden outputs again, then examine the diff
cargo test --features e2e --test e2e -- --nocapture   # end-to-end tests with a real Cribl (needs Docker)
cargo test --features e2e --test fuzz -- --nocapture  # schema fuzz against a real Cribl (needs Docker)
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --check
```

**Golden tests** (`tests/golden.rs`) build each case in `tests/fixtures/cases/<case>/src`. They
compare the result with `expected/`. They also make sure that the `.crbl` is the same at each build.
The `package.json` name of a case must be the same as its directory name.

**End-to-end tests** (`tests/e2e.rs`) start the Cribl image in `tests/e2e/CRIBL_IMAGE` in Docker.

- For each case with an `e2e/` directory, the test imports the pack and sends
  `e2e/input.ndjson` through it. It compares the output with `e2e/expected.ndjson`.
- The test makes sure that each Chain case and its `@include` case give the same output.
- The test imports each other case to make sure that Cribl accepts it.

**Schema fuzz** (`tests/fuzz.rs`) finds cases that the schema check lets through but Cribl
rejects. The test makes pipeline functions and route tables from `schema/cribl.json`. It changes
some of them so that they do not match the schema. It imports them into the Cribl image in
`tests/e2e/CRIBL_IMAGE` and asks Cribl to load them. Docker must run.

- `CRBL_FUZZ_SEED`: the seed, in decimal or in hex with a `0x` prefix. Default: `0x5eed_c0de`.
- `CRBL_FUZZ_CASES`: the number of pipeline cases. Default: `600`.
- `CRBL_FUZZ_ROUTE_CASES`: the number of route table cases. Default: `30`.

The same seed makes the same cases. A failed run shows the seed.

A miss is a case that Cribl rejects and the schema check does not warn about. A miss fails the run.
To fix a miss, change the check in `src/schema.rs`. A case that Cribl accepts and the check warns
about is not a miss. The run only counts it. If Cribl rejects a case because of its environment
(for example, a missing file) and not because of the schema, add the case to
`ENVIRONMENT_DEPENDENT` in `tests/fuzz.rs`. Give the error text that names the missing thing.
If Cribl rejects a value in a small language (for example, a regex), add a value that Cribl
accepts to `KNOWN_GOOD_STRINGS` in `tests/fuzz/gen.rs`.

Each miss writes a file `tests/fixtures/fuzz/<function id or routes>-<hash>.yml`. Commit the
file with the fix of the check. Plain `cargo test` (no Docker) builds each file and makes sure that
the check warns about it.

`docs/cribl-format-notes.md` records the Cribl format that `crbl-packer` uses.

**Cribl schema.** `schema/cribl.json` must be for the same Cribl version as
`tests/e2e/CRIBL_IMAGE`. A test makes sure of this. When you change the image, do these steps:

1. Get `upstream-openapi.yml` from
   [criblio/terraform-provider-criblio](https://github.com/criblio/terraform-provider-criblio).
   Use the commit whose `info.version` is the new Cribl version.
2. Do this command:
   `cargo run --example extract_cribl_schema -- upstream-openapi.yml > schema/cribl.json`
3. Do `cargo test`, then examine the diff of `schema/cribl.json`.

**Releases.** Each push to `main` publishes a pre-release, `v<MAJOR>.<MINOR>.<PATCH>-beta-<commit>`.
A `v*` tag publishes a full release.

## License

MIT. See [LICENSE](LICENSE).
