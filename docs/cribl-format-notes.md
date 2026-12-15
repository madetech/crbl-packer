# Cribl pack format notes (ground truth)

Captured from a real Cribl Stream `cribl/cribl:4.21.0` (build `4.21.0-5bbb9984`, single-instance mode, arm64 container)
via `scripts/cribl-reference-export.sh`. The fixture is `tests/fixtures/reference/reference.crbl`.
Everything below was observed, not assumed, except where marked **(filesystem fallback)**.

## 0. Official sources

Cribl publishes an OpenAPI 3.1 spec, "Cribl API Reference". A copy is `upstream-openapi.yml` in
[criblio/terraform-provider-criblio](https://github.com/criblio/terraform-provider-criblio). The copy
checked on 2026-12-15 has `info.version: 4.21.0-5bbb9984`, the same build as `tests/e2e/CRIBL_IMAGE`.

- It defines the API objects for `Pipeline` (the `conf` matches `conf.yml`), one
  `PipelineFunction<Name>` schema per function id (73 in 4.21, `serde` among them), `Routes`, and
  the pack-scoped `/p/{pack}/...` resources.
- `PackRequestBody` accepts `source` as an uploaded file, a URL to a `.crbl`, or a Git URL, with a
  semver `spec`.
- `PackInstallInfo` has `dependencies` ("Map of Pack dependency identifiers to their version
  constraints") and `exports`. No docs page explains them. Observed on 4.21.0 (2026-12-15): both
  are read from `package.json` and returned by `GET /packs/<id>`, and nothing else. A pack whose
  `dependencies` names a pack that is not installed, or an installed pack at a version outside the
  range, imports with no warning; the pack it names can be uninstalled with no warning; nothing is
  installed for it. So Cribl packs still cannot depend on other packs. What `exports` does at run
  time was not tested.
- These are API schemas. No Cribl document says that the files in a pack have the same shape,
  and nothing defines the `.crbl` archive, the directory layout or the `package.json` fields.
  The sections below remain the only source for those.
- The importer does not apply these schemas. Observed on 4.21.0: a pack imports with no warning
  and runs when a function has no `conf`, a Chain has no `conf.processor`, or an Eval `add` entry
  has no `value`; Cribl stores them as written. A route without `name` or `final` loads as
  `name: ""`, `final: true`. `crbl-packer` checks built packs against these schemas
  (`schema/cribl.json`, `src/schema.rs`) and reports `schema-mismatch` warnings.
- The function loader is stricter than these schemas. When a pipeline loads (preview or a route),
  Cribl runs each function's `init`, and a failure logs `failed to load function` on channel
  `pipe:<pipeline>`; the function does nothing. Each function's code and an on-box schema are under
  `/opt/cribl/default/cribl/functions/<id>/` in the image (`index.js`, `conf.schema.json`); the
  on-box `default` values are for the UI only, the loader does not fill them in. Observed on 4.21.0
  (schema fuzz, `tests/fuzz.rs`, and preview probes, 2026-12-15); `src/schema.rs` adds each as an
  overlay to the API schemas:
  - Keys the loader needs (`REQUIRED_AT_RUNTIME`): Flatten `fields`, Lookup `inFields`, Windows SID
    Lookup `fields`, Code `code`, OTLP Traces `otlpVersion`, Regex Filter `regex`, Store
    `destination`, Send `sendUrlTemplate` and `mode`, Join `stageId`, Local Search Ruleset Runner
    `rulesetType`, CEF `header`, Redis `rootNodes` for `deploymentType` `cluster` and `sentinel`.
  - Values the loader refuses as empty (`NON_EMPTY_AT_RUNTIME`): Handlebars `templates` (no
    items); Regex Filter `regex`, Store `destination` and Send `sendUrlTemplate` (`""`; `" "`
    loads); Code `code` (`""` or only white space: the loader trims it with JavaScript's
    `String.trim`, so U+00A0, U+3000 and U+FEFF count as white space).
  - Narrower values (`ALLOWED_AT_RUNTIME`): Store `type` only `lookup`; Store `compress` only
    `true`, `false` or `auto` (strings); Send `mode` only `metrics` (`sender` sends to a Cribl
    Search job and fails with "reading 'createDestination'").
  - Rules over several keys (`RULES_AT_RUNTIME`): CEF `header` has exactly the seven CEF header
    names (repeats load); Auto Timestamp needs `defaultTimezone` (any string) when `timestamps` has
    items; DNS Lookup needs a non-empty `dnsLookupFields` or `reverseLookupFields`; Serialize types
    `csv`, `elff` and `clf` need a non-empty `fields`; Local Search Ruleset Runner needs `rulesetId`
    or `ruleset`; Multi-value Expand `rowLimit`, when set and not null, is a whole number from 1
    to 9007199254740991 (`Number.MAX_SAFE_INTEGER`); Send must not have `tee: true` (with
    `tee`, `metrics` runs as `sender`).
  - Lists of the same length (`SAME_LENGTH_AT_RUNTIME`): Multi-value Expand `targetNames`, when
    set, has as many items as `sourceFields`.
  - A number at most another (`AT_MOST_AT_RUNTIME`): Sort `topN` is not more than `maxEvents`
    when `maxEvents` is at least 1 and less than 10000. The loader ignores `maxEvents: 0`, and when
    `topN` and `maxEvents` are both 10000 or more it sets `topN` to 10000 (Cribl's
    `DEFAULT_SORT_MAX_EVENTS_IN_MEMORY`, seen in its log "applying implicit topN to sort").
  - `join`, `union` and `window` (`SEARCH_ONLY_FUNCTIONS`) never load in Stream: `join` and `union`
    fail with "Cannot read properties of undefined (reading 'getRepo')" with every key set, and
    `window` with "window is not defined", or for a real window function name ("prev",
    "row_number") "multiple window function declarations with same name". Seen in preview and in a
    pack routed by the worker.
  - The loader does not load a function with `disabled: true`: a disabled Lookup without
    `inFields`, Flatten without `fields`, Code with empty `code`, Send without `mode`, Sort with
    `topN` more than `maxEvents`, `join` and `window` gave no load error. So none of the above
    applies to a disabled function; the API schema does. A function in a group with
    `disabled: true` is still loaded (a Lookup without `inFields` there failed).
  - Some functions fail for reasons outside the pack (`ENVIRONMENT_DEPENDENT` in `tests/fuzz.rs`):
    GeoIP needs a MaxMind file in `/opt/cribl/data/lookups/` (ENOENT); Lake Export needs a Cribl
    Lake dataset; Search Engine Export a search engine dataset; Metrics Export the
    `customer-metrics` feature flag; Local Search Ruleset Runner with `rulesetType: dataset` the
    local search dataset `main`; Redis and SNMP Trap Serialize fail with "Unknown secret" for a
    secret that does not exist; Redis with TLS reads its key and certificate files on Cribl's host
    (ENOENT for a file that does not exist).
  - Small languages are not checked: aggregation expressions (`count()`; Eventstats needs
    `count().as(c)`), relative times (`-1h`), Regex Extract regexes in `/.../` form, Redis command
    names and URLs, Aggregate Metrics `prefix` (a field path), and Cribl Guard ruleset names
    (`Default` and the others in `/opt/cribl/default/cribl/sds-rulesets.yml`).

Cribl's docs say about the container only that a `.crbl` is a tarball of regular files and
directories (no symlinks), that the pack id is `package.json` `name`, and that a pack in Git is an
exported `.crbl` extracted at the repository root
([packs standards](https://docs.cribl.io/stream/packs-standards/),
[external Git repos](https://docs.cribl.io/stream/pack-config-management-external-git-repo/)).

## 1. Archive layout (`tar tzvf`)

Gzipped tar, produced by `GET /api/v1/packs/<id>/export?mode=merge`. Entries are at the **root** (no top folder, no `./` prefix).
**Directory entries are present** (`drwxr-xr-x`), listed before their children. All entries: uid 0, gid 0, no user/group names,
modes `0755` dirs / `0644` files, mtime = export time (same for all entries).

```
drwxr-xr-x  0 0      0           0 11 Dec 12:32 data
drwxr-xr-x  0 0      0           0 11 Dec 12:32 data/lookups
-rw-r--r--  0 0      0          40 11 Dec 12:32 data/lookups/hosts.csv
-rw-r--r--  0 0      0          41 11 Dec 12:32 data/lookups/hosts.yml
drwxr-xr-x  0 0      0           0 11 Dec 12:32 data/uploads
drwxr-xr-x  0 0      0           0 11 Dec 12:32 default
drwxr-xr-x  0 0      0           0 11 Dec 12:32 default/pipelines
drwxr-xr-x  0 0      0           0 11 Dec 12:32 default/pipelines/inner
-rw-r--r--  0 0      0         480 11 Dec 12:32 default/pipelines/inner/conf.yml
drwxr-xr-x  0 0      0           0 11 Dec 12:32 default/pipelines/mid__leaf__deep
-rw-r--r--  0 0      0         183 11 Dec 12:32 default/pipelines/mid__leaf__deep/conf.yml
drwxr-xr-x  0 0      0           0 11 Dec 12:32 default/pipelines/outer
-rw-r--r--  0 0      0         898 11 Dec 12:32 default/pipelines/outer/conf.yml
-rw-r--r--  0 0      0         210 11 Dec 12:32 default/pipelines/route.yml
-rw-r--r--  0 0      0          73 11 Dec 12:32 default/vars.yml
-rw-r--r--  0 0      0          95 11 Dec 12:32 package.json
```

Notes: `data/uploads` is an always-present empty dir. Only `package.json` is at the root.
`package.json` is a single line, no trailing newline:
`{"description":"Reference pack","version":"1.0.0","displayName":"Reference","name":"reference"}`
(note: the key is `name`; the REST create payload used `id`). The importer is happy with exactly this shape.
Importing the archive on a fresh Cribl places everything under `/opt/cribl/default/<id>/` (+ `data/packs/<id>/lookups/`), not `local/`.

## 2. Paths of each content kind

| Kind | Path in archive | Observed? |
|---|---|---|
| Pipelines | `default/pipelines/<id>/conf.yml` | yes |
| Routes | `default/pipelines/route.yml` | yes |
| Vars | `default/vars.yml` | yes |
| Lookup data | `data/lookups/<name>.csv` | yes |
| Lookup metadata | `data/lookups/<name>.yml` (index file per lookup: `id`, `version`, `size`) | yes |
| Parsers (library) | `default/parsers.yml` (map `id -> {lib,type,...}`) | yes |
| Regexes (library) | `default/regexes.yml` (map `id -> {lib,description,regex}`) | yes |
| Grok patterns | `default/grok-patterns/<file>` (plain files, one per pattern file, no extension) | yes. Once a pack gets any grok file, the export also contained Cribl's built-in `aws core-patterns firewalls httpd java linux-syslog` files. |
| Schemas | `default/schemas.yml` index plus `default/schemas/<id>.json`. The export also carried built-in `cribl_internal.json` and `sample_schema.json`. | yes |
| Samples | `data/samples/<id>.json` plus index `default/samples.yml` (`id -> {sampleName,created,size,numEvents}`) | **filesystem fallback**: see below |
| `package.json` | root | yes |

Metadata files: yes. There is **one `<name>.yml` per lookup** (not a single index). Its content is
```
id: hosts.csv
version: aAbA2vlu      # random 8-char token, differs on every run
size: 40               # == byte size of the csv
```
`vars.yml` etc. do not exist until the first var is created (a bare new pack contains only `package.json`).
The lookup `.yml` is regenerated by Cribl on import; the importer does not require it to be exact, but keep it consistent when generating packs.

Samples: the REST API could not create a pack sample (`POST /p/<id>/system/samples` returned `Unable to find sample with id=undefined` for every body tried; there is no PUT upload route),
so the layout was captured by writing `data/packs/<id>/samples/s1.json` (`[{"_raw":"a=1"}]`) and `local/<id>/samples.yml` inside the container and exporting.
Cribl then exported `data/samples/s1.json` and `default/samples.yml`. The reference fixture does not include samples.
(`data/packs/<id>/` is Cribl's runtime data dir for the pack, `local/<id>/` its config overlay, `default/<id>/` the installed pack; export merges local over default.)

## 3. `conf.yml` shape

`default/pipelines/inner/conf.yml` (group `g1` + a `final` function):
```yaml
output: default
streamtags: []
groups:
  g1:
    name: Group One
    description: first group
    disabled: false
asyncFuncTimeout: 1000
functions:
  - id: eval
    filter: "true"
    disabled: false
    conf:
      add:
        - disabled: false
          name: inner_ran
          value: "true"
    groupId: g1
  - id: eval
    filter: "true"
    disabled: false
    conf:
      add:
        - disabled: false
          name: inner_final
          value: "true"
    final: true
```
- Top-level keys: `output`, `streamtags`, optional `groups` (map `groupId -> {name, description, disabled}`), `asyncFuncTimeout`, `functions` (list). `description` may also appear at top level when set.
- Function keys: `id` (function type), `filter` (JS expression as a **string**, `"true"`), `disabled`, `conf` (function-specific), optional `groupId`, optional `final: true`. Key order Cribl writes: `id, filter, disabled, conf, groupId, final`.
- `groupId` sits after `conf`; `final` is only written when true.
- Chain function, same-pack target (`outer/conf.yml`):
```yaml
  - id: chain
    filter: "true"
    disabled: false
    conf:
      processor: inner
```
  `conf.processor` is the bare pipeline id for a pipeline in the same pack. (Cross-pack form not captured; Cribl's UI uses `pack:<packId>` for packs.)
- Lookup function: `conf.file: hosts.csv` (bare lookup file name, resolved against the pack's own lookups) and
```yaml
    conf:
      matchMode: exact
      matchType: specific
      reload: {type: never}
      file: hosts.csv
      inFields: [{eventField: host, lookupField: hostname}]
      outFields: [{lookupField: owner, eventField: owner}]
      addToEvent: false
      ignoreCase: false
```
  (`reload` written block-style in the file.) Verified at runtime: event `host=web01` gained `owner=team-a`.
- Parser function: in 4.21 its id is **`serde`** (display name "Parser"; there is no function `parser`: `could not find function, id=parser`).
  Its `conf.schema.json` has `mode`, `type` (`auto|csv|elff|clf|kvp|json|delim|regex|grok`), `srcField`, `dstField`, `fields`, `keep`, `remove`, `fieldFilterExpr`, `cleanFields`, `delimChar`... and **no field referencing a library parser** (no `libRef`/`lib`). Library parsers (`default/parsers.yml`) are not referenced by id from pipeline confs, so Task 4's catalogue needs no entry for Parser. Same for `lookup` (only `file`). I grepped all 70-odd function conf schemas for "lib": only `detection_rules` matched.
- Expression note: pack vars are read in expressions as **`C.vars.<id>`** (lowercase `vars`). `C.Vars.env_tag` silently evaluates to undefined (the field is dropped). Verified: `C.vars.env_tag` -> `"prod"`.

## 4. `route.yml` and `vars.yml`

`default/pipelines/route.yml`:
```yaml
id: default
routes:
  - id: all
    name: all
    final: true
    disabled: false
    pipeline: outer
    description: ""
    enableOutputExpression: false
    filter: "true"
    clones: []
    output: default
```
A new pack has a single route table with `id: default`. Route `pipeline` is the bare pipeline id inside a pack. In the **global** route table, a route naming a pack uses `pipeline: pack:<packId>` (verified, section 8).

`default/vars.yml` (map keyed by var id; the value is a JS expression string, so a string literal is quoted twice):
```yaml
env_tag:
  type: string
  value: "'prod'"
  description: environment tag
```

## 5. See section 3 (Lookup `conf.file` = `hosts.csv`; Parser = function `serde`, no library reference field).

## 6. `__` in IDs

`mid__leaf__deep` was **accepted**: `POST /p/reference/pipelines` returned 200, and the export contains `default/pipelines/mid__leaf__deep/conf.yml`. It also **ran**: routing to it produced `{"tag":"prod","cribl_pipe":"mid__leaf__deep"}`. Re-import of the archive kept it.

## 7. Final-in-chain behaviour (load-bearing): spec assumption HOLDS

Setup: global route `filter true -> pipeline pack:reference -> output sink` (webhook), pack route -> `outer`.
`outer` = Eval(`outer_before`, `tag`), Lookup(hosts.csv), Chain(`inner`), Eval(`outer_after`). `inner` = Eval(`inner_ran`, group g1), Eval(`inner_final`, `final: true`).
Sent `POST :10080/cribl/_bulk {"host":"web01","_raw":"hello"}`; the webhook received:
```json
{"host":"web01","_raw":"hello","_time":1796992216.318,"outer_before":true,"owner":"team-a","inner_ran":true,"inner_final":true,"cribl_pipe":["inner","outer"]}
```
`outer_before`, `owner`, `inner_ran`, `inner_final` are present; **`outer_after` is absent**. So a `final` function inside a chained pipeline **does stop** the enclosing pipeline: functions after the Chain in `outer` do not run. This matches the spec's `@include` equivalence assumption (inlining inner's functions into outer with the `final` kept). Caveat: `cribl_pipe` shows `["inner","outer"]` (the pack pipelines are recorded in that field), which a flattened pack will no longer show. Also note `tag` was missing in this run only because that run used the wrong-case `C.Vars`; the committed script uses `C.vars`.

## 8. REST endpoints used (single-instance; base `http://localhost:19000/api/v1`, `Authorization: Bearer <token>`)

There is no served OpenAPI document (`/api/v1/openapi*`, `/api-docs/*` are 404 or the SPA); endpoints were found by probing and from on-box function schemas (`/opt/cribl/default/cribl/functions/*/conf.schema.json`).
Distributed mode would prefix `/m/<group>`; not tested.

- **Health**: `GET /health` -> `{"status":"healthy",...}`. It goes green before all handlers are up; `POST /packs` right after returned 500 `no handler for req=list:/inputs`. Poll `GET /system/inputs` until 200 before mutating.
- **Login**: `POST /auth/login` `{"username":"admin","password":"admin"}` -> `{"token":"<jwt>","forcePasswordChange":true}`. Token lifetime 1 h. Login is rate limited (a few rapid logins -> `Too many requests`). With `forcePasswordChange:true` the token **still works for everything**; the password can optionally be changed with
  `PATCH /system/users/admin` `{"id":"admin","username":"admin","first":"admin","last":"admin","email":"admin","roles":["admin"],"disabled":false,"password":"<new>"}` (200). After that `admin/admin` no longer logs in. `POST /system/users/admin` is 404.
- **Create pack**: `POST /packs` `{"id":"reference","description":"..","version":"1.0.0","displayName":".."}` -> `{"items":[{"id":"reference","source":"file:/opt/cribl/default/reference","version":"1.0.0","warnings":[]}],"count":1}`.
- **Import pack from .crbl** (two steps):
  1. `PUT /packs?filename=reference.crbl` with `content-type: application/octet-stream`, raw bytes as body -> `{"source":"reference.5zbPXLJ.crbl"}`
  2. `POST /packs` `{"source":"reference.5zbPXLJ.crbl"}` -> `{"items":[{"id":"reference","source":"file:/opt/cribl/state/packs/reference.5zbPXLJ.crbl","version":"1.0.0","warnings":[]}],"count":1}`
  The pack id comes from `package.json` `name`. Importing over an existing id was not tested.
- **Export pack**: `GET /packs/<id>/export?mode=merge` -> `application/octet-stream` tar.gz. `mode` is required (`Required query parameter missing: mode`).
- **Pack-scoped resources** use prefix `/p/<packId>`: `POST /p/reference/pipelines` `{"id":..,"conf":{...conf.yml content as JSON...}}`; `POST /p/reference/lib/vars` `{"id":"env_tag","type":"string","value":"'prod'","description":".."}`; `PATCH /p/reference/routes/default` `{"id":"default","routes":[...]}`; `POST /p/reference/lib/parsers|regex|grok|schemas`. (`lib/regex` -> `regexes.yml`; `lib/grok` body is `{"id","content"}`; `lib/schemas` body `schema` must be a JSON **string**.)
- **Pack-scoped lookup**: two steps. `PUT /p/reference/system/lookups?filename=hosts.csv` (`content-type: text/csv`, raw body) -> `{"filename":"hosts.csv.qX0LnRx.tmp","rows":2,"size":40}`; then `POST /p/reference/system/lookups` `{"id":"hosts.csv","fileInfo":{"filename":"hosts.csv.qX0LnRx.tmp"}}` -> `{"items":[{"id":"hosts.csv","version":"tWagWA7v","size":40,"modified":...}],"count":1}`. On disk: `data/packs/reference/lookups/hosts.csv` + `.yml`.
- **HTTP source**: `POST /system/inputs` `{"id":"http_in","type":"http","disabled":false,"host":"0.0.0.0","port":10080,"authTokens":[],"pipeline":"","connections":[]}` (200; defaults fill in `sendToRoutes:true`). Send events to `POST http://localhost:10080/cribl/_bulk` with body `{"host":"web01","_raw":"hello"}` (NDJSON) -> `{"message":"success","count":1}`. The container must publish 10080.
- **Webhook destination**: `POST /system/outputs` `{"id":"sink","type":"webhook","url":"http://host.docker.internal:19999/","method":"POST","format":"ndjson"}` (200). Payload is gzip-compressed by default (`compress:true`); decode `content-encoding: gzip`.
- **Route to a pack** (global table): `PATCH /routes/default`
  `{"id":"default","routes":[{"id":"to_ref","name":"to_ref","final":true,"disabled":false,"pipeline":"pack:reference","description":"","enableOutputExpression":false,"filter":"true","clones":[],"output":"sink"}]}`. The route names the pack as `pipeline: "pack:<packId>"`. A fresh instance has one route table `default` with route `default -> main`; restore it with the same PATCH (`"pipeline":"main","output":"default"`).
- **Delete pack**: `DELETE /packs/<id>` -> `{"items":[{"id":"reference","source":...}],"count":1}`, 200; all dirs (`default/`, `local/`, `data/packs/`) removed. **It fails with 500 if any route references the pack**: `failed to uninstall: Cannot uninstall Pack since it is being referenced by the route "to_ref".` Reset routes first.
- List: `GET /packs`, `GET /p/<id>/pipelines`.

## Implementation concerns for later tasks

- Archive root has no top folder; generate dir entries too and `package.json` with key `name`.
- Do not rely on `data/lookups/<name>.yml` content being stable (random `version`); regenerate or copy.
- Pack vars: expression namespace is `C.vars.<id>`; any rewriting of var references must target that.
- Pipeline IDs with `__` are valid.
- `final` in a chained pipeline stops the whole outer pipeline, so inlining must keep `final` semantics per section 7.
