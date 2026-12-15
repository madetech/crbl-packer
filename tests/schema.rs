//! Built packs are checked against Cribl's own pipeline and route schemas.

use crbl_packer::build_pack;
use crbl_packer::diag::{Code, Diag, Severity};
use std::path::Path;

fn write(dir: &Path, files: &[(&str, &str)]) {
    for (p, c) in files {
        let t = dir.join(p);
        std::fs::create_dir_all(t.parent().unwrap()).unwrap();
        std::fs::write(t, c).unwrap();
    }
}

/// The route table Cribl writes for a new pack (docs/cribl-format-notes.md section 4).
const ROUTE: &str = "id: default\nroutes:\n  - id: all\n    name: all\n    final: true\n    disabled: false\n    pipeline: main\n    description: \"\"\n    enableOutputExpression: false\n    filter: \"true\"\n    clones: []\n    output: default\n";

/// Builds a pack whose `main` pipeline has `conf`, and returns its schema diagnostics.
fn schema_diags(conf: &str, extra: &[(&str, &str)]) -> Vec<Diag> {
    let d = tempfile::tempdir().unwrap();
    let mut files = vec![
        ("package.json", r#"{"name":"p","version":"1.0.0"}"#),
        ("default/pipelines/route.yml", ROUTE),
        ("default/pipelines/main/conf.yml", conf),
    ];
    files.extend_from_slice(extra);
    write(d.path(), &files);
    build_pack(d.path())
        .diags
        .items
        .into_iter()
        .filter(|d| d.code == Code::SchemaMismatch)
        .collect()
}

fn one(diags: &[Diag]) -> &Diag {
    assert_eq!(diags.len(), 1, "{diags:?}");
    &diags[0]
}

#[test]
fn schema_mismatch_is_a_warning() {
    assert_eq!(Code::SchemaMismatch.severity(), Severity::Warning);
    assert_eq!(Code::SchemaMismatch.as_str(), "schema-mismatch");
}

#[test]
fn a_pipeline_as_cribl_writes_it_passes() {
    // docs/cribl-format-notes.md section 3, `inner` and `outer`.
    let conf = r#"output: default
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
  - id: chain
    filter: "true"
    disabled: false
    conf:
      processor: inner
  - id: lookup
    filter: "true"
    disabled: false
    conf:
      matchMode: exact
      matchType: specific
      reload: {type: never}
      file: hosts.csv
      inFields: [{eventField: host, lookupField: hostname}]
      outFields: [{lookupField: owner, eventField: owner}]
      addToEvent: false
      ignoreCase: false
    final: true
"#;
    assert_eq!(schema_diags(conf, &[]), vec![]);
}

#[test]
fn an_unknown_function_id_is_reported() {
    let d = schema_diags("functions:\n  - id: parser\n    conf: {}\n", &[]);
    let d = one(&d);
    assert_eq!(d.file.as_deref(), Some("default/pipelines/main/conf.yml"));
    assert!(d.message.contains("functions[0]"), "{}", d.message);
    assert!(
        d.message.contains("unknown function `parser`"),
        "{}",
        d.message
    );
}

#[test]
fn an_unknown_conf_key_is_reported() {
    let d = schema_diags(
        "functions:\n  - id: eval\n    conf: {add: [], ad: []}\n",
        &[],
    );
    let d = one(&d);
    assert!(
        d.message.contains("functions[0](eval).conf"),
        "{}",
        d.message
    );
    assert!(d.message.contains("unknown key `ad`"), "{}", d.message);
}

#[test]
fn a_missing_required_key_is_reported() {
    let d = schema_diags("functions:\n  - id: chain\n    conf: {}\n", &[]);
    assert!(
        one(&d).message.contains("missing required key `processor`"),
        "{}",
        one(&d).message
    );
}

#[test]
fn a_wrong_type_is_reported() {
    let d = schema_diags("asyncFuncTimeout: soon\nfunctions: []\n", &[]);
    let m = &one(&d).message;
    assert!(m.contains("asyncFuncTimeout"), "{m}");
    assert!(m.contains("expected integer, found string"), "{m}");
}

#[test]
fn the_message_names_the_cribl_version() {
    let d = schema_diags("functions:\n  - id: parser\n", &[]);
    let v = crbl_packer::schema::cribl_version();
    assert!(one(&d).message.contains(v), "{}", one(&d).message);
}

#[test]
fn custom_functions_in_the_pack_are_not_checked() {
    let d = schema_diags(
        "functions:\n  - id: myfn\n    conf: {anything: 1}\n",
        &[(
            "default/functions/myfn/index.js",
            "exports.process = e => e;\n",
        )],
    );
    assert_eq!(d, vec![]);
}

#[test]
fn the_route_table_is_checked() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[
            ("package.json", r#"{"name":"p","version":"1.0.0"}"#),
            (
                "default/pipelines/route.yml",
                "id: default\nroutes:\n  - id: all\n    pipeline: main\n    final: \"yes\"\n",
            ),
            ("default/pipelines/main/conf.yml", "functions: []\n"),
        ],
    );
    let r = build_pack(d.path());
    let s: Vec<_> = r
        .diags
        .items
        .iter()
        .filter(|d| d.code == Code::SchemaMismatch)
        .collect();
    assert_eq!(s.len(), 1, "{s:?}");
    assert_eq!(s[0].file.as_deref(), Some("default/pipelines/route.yml"));
    assert!(s[0].message.contains("routes[0]"), "{}", s[0].message);
    assert!(
        s[0].message
            .contains("routes[0](all).final: expected boolean, found string"),
        "{}",
        s[0].message
    );
}

#[test]
fn a_route_may_leave_out_name_and_final() {
    // Cribl loads these as `name: ""` and `final: true`.
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[
            ("package.json", r#"{"name":"p","version":"1.0.0"}"#),
            (
                "default/pipelines/route.yml",
                "id: default\nroutes:\n  - id: all\n    pipeline: main\n",
            ),
            ("default/pipelines/main/conf.yml", "functions: []\n"),
        ],
    );
    assert_eq!(build_pack(d.path()).diags.items, vec![]);
}

#[test]
fn a_pack_with_errors_is_not_schema_checked() {
    // The tree of a failed build is not what Cribl would get, so checking it would mislead.
    let d = schema_diags(
        "functions:\n  - id: parser\n  - id: chain\n    conf: {processor: '@nope/x'}\n",
        &[],
    );
    assert_eq!(d, vec![]);
}

#[test]
fn the_built_output_is_checked_not_the_source() {
    // `@include` is not a Cribl function; after the build it is gone.
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[
            (
                "parent/package.json",
                r#"{"name":"parent","version":"1.0.0"}"#,
            ),
            (
                "parent/crbl-packer.yml",
                "deps:\n  common:\n    path: ../common\n",
            ),
            ("parent/default/pipelines/route.yml", ROUTE),
            (
                "parent/default/pipelines/main/conf.yml",
                "functions:\n  - id: \"@include\"\n    conf: {from: common, pipeline: norm}\n",
            ),
            (
                "common/package.json",
                r#"{"name":"common","version":"1.0.0"}"#,
            ),
            (
                "common/default/pipelines/norm/conf.yml",
                "functions:\n  - id: eval\n    filter: \"true\"\n    conf: {add: [{name: x, value: \"1\"}]}\n",
            ),
        ],
    );
    let r = build_pack(&d.path().join("parent"));
    assert_eq!(r.diags.items, vec![]);
}

#[test]
fn the_schema_matches_the_cribl_image_the_e2e_tests_use() {
    let image = std::fs::read_to_string("tests/e2e/CRIBL_IMAGE").unwrap();
    let tag = image.trim().rsplit(':').next().unwrap();
    let v = crbl_packer::schema::cribl_version();
    assert!(
        v == tag || v.starts_with(&format!("{tag}-")),
        "schema/cribl.json is for Cribl {v} but tests/e2e/CRIBL_IMAGE is {tag}: re-extract it (see README, Development)"
    );
}

#[test]
fn one_problem_is_reported_once() {
    // `type` is both an enum property and the key that picks the Serde branch.
    let d = schema_diags(
        "functions:\n  - id: serde\n    conf: {mode: extract, type: bogus, srcField: _raw}\n",
        &[],
    );
    assert!(
        one(&d).message.contains("unknown `type` `bogus`"),
        "{}",
        one(&d).message
    );
}

#[test]
fn yaml_merge_keys_are_resolved_first() {
    let conf = "base: &e {id: eval, filter: \"true\", conf: {add: []}}\nfunctions:\n  - <<: *e\n    filter: \"false\"\n";
    let d = schema_diags(conf, &[]);
    // `base` is the only problem: Pipeline conf does not allow it.
    assert!(
        one(&d).message.contains("unknown key `base`"),
        "{}",
        one(&d).message
    );
}

#[test]
fn lookahead_patterns_are_applied() {
    // Rename names must not start with `__`: `^(?!__).+`.
    let d = schema_diags(
        "functions:\n  - id: rename\n    conf: {rename: [{currentName: a, newName: __b}]}\n",
        &[],
    );
    assert!(one(&d).message.contains("newName"), "{}", one(&d).message);
    let ok = schema_diags(
        "functions:\n  - id: rename\n    conf: {rename: [{currentName: a, newName: b}]}\n",
        &[],
    );
    assert_eq!(ok, vec![]);
}

#[test]
fn a_value_with_several_allowed_types_names_them_all() {
    // Metrics Export `labelFields.field.path` items may be a string or a number.
    let d = schema_diags(
        "functions:\n  - id: metrics_export\n    conf: {labelFields: {mode: object, field: {raw: x, path: [true]}}}\n",
        &[],
    );
    let msgs: Vec<_> = d.iter().map(|d| d.message.as_str()).collect();
    assert!(
        msgs.iter()
            .any(|m| m.contains(" or ") && m.contains("found boolean")),
        "{msgs:?}"
    );
}

#[test]
fn a_whole_float_matches_an_integer_enum() {
    assert!(crbl_packer::schema::enum_contains(
        &[serde_json::json!(1)],
        &serde_json::json!(1.0)
    ));
}

#[test]
fn the_schema_uses_only_keywords_the_validator_applies() {
    // Re-extracting a newer spec must not quietly weaken the check.
    let s: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string("schema/cribl.json").unwrap()).unwrap();
    let mut found = std::collections::BTreeSet::new();
    fn walk(v: &serde_json::Value, found: &mut std::collections::BTreeSet<String>) {
        match v {
            serde_json::Value::Object(m) => {
                for (k, x) in m {
                    found.insert(k.clone());
                    if k == "properties" {
                        for p in x.as_object().unwrap().values() {
                            walk(p, found);
                        }
                    } else {
                        walk(x, found);
                    }
                }
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, found)),
            _ => {}
        }
    }
    for def in s["$defs"].as_object().unwrap().values() {
        walk(def, &mut found);
    }
    let unsupported: Vec<_> = found
        .iter()
        .filter(|k| !crbl_packer::schema::KEYWORDS.contains(&k.as_str()))
        .collect();
    assert!(
        unsupported.is_empty(),
        "keywords the validator ignores: {unsupported:?}"
    );
}

#[test]
fn every_schema_pattern_is_applied() {
    let s = std::fs::read_to_string("schema/cribl.json").unwrap();
    let re = regex::Regex::new(r#""pattern":"((?:[^"\\]|\\.)*)""#).unwrap();
    for c in re.captures_iter(&s) {
        let p: String = serde_json::from_str(&format!("\"{}\"", &c[1])).unwrap();
        assert!(
            crbl_packer::schema::pattern_supported(&p),
            "pattern {p} is neither a regex-crate regex nor hand-coded"
        );
    }
}

/// The schema diagnostics of a `main` pipeline whose only function is `function`, a YAML flow
/// mapping.
fn function_diags(function: &str) -> Vec<String> {
    schema_diags(&format!("functions:\n  - {function}\n"), &[])
        .into_iter()
        .map(|d| d.message)
        .collect()
}

const CEF_HEADERS: &str = "[{name: cef_version, value: '1'}, {name: device_vendor, value: '1'}, \
    {name: device_product, value: '1'}, {name: device_version, value: '1'}, \
    {name: device_event_class_id, value: '1'}, {name: name, value: '1'}, \
    {name: severity, value: '1'}]";

#[test]
fn what_cribl_fails_to_load_is_reported() {
    // Cribl 4.21's function loader rejects each of these, although the API schema accepts them.
    // The comment is Cribl's error.
    let cases: &[(&str, &str)] = &[
        // t.fields is not iterable
        ("{id: flatten, conf: {}}", "missing required key `fields`"),
        // Cannot read properties of undefined (reading 'forEach')
        (
            "{id: lookup, conf: {file: a}}",
            "missing required key `inFields`",
        ),
        // Cannot read properties of undefined (reading 'filter')
        ("{id: sidlookup, conf: {}}", "missing required key `fields`"),
        // Code can't be left empty!
        ("{id: code, conf: {}}", "missing required key `code`"),
        (
            "{id: code, conf: {code: ''}}",
            "conf.code: is empty or only white space",
        ),
        // The loader trims `code` first (code/index.js `t.code=t.code?t.code.trim():""`), with
        // ECMAScript's white space: U+FEFF and U+3000 too.
        (
            "{id: code, conf: {code: \"  \\n\\t \"}}",
            "conf.code: is empty or only white space",
        ),
        (
            "{id: code, conf: {code: \"\\uFEFF\\u00A0\\u3000\"}}",
            "conf.code: is empty or only white space",
        ),
        // Unsupported OTLP version undefined
        (
            "{id: otlp_traces, conf: {}}",
            "missing required key `otlpVersion`",
        ),
        // missing required parameter: regex
        (
            "{id: regex_filter, conf: {}}",
            "missing required key `regex`",
        ),
        (
            "{id: regex_filter, conf: {regex: ''}}",
            "conf.regex: is shorter than 1",
        ),
        // Templates configuration is required and cannot be empty
        (
            "{id: handlebars, conf: {templates: []}}",
            "conf.templates: has 0 items, fewer than 1",
        ),
        // invalid store type: a
        (
            "{id: store, conf: {type: a, destination: a}}",
            "\"a\" is not one of: \"lookup\"",
        ),
        // destination required for store type lookup
        (
            "{id: store, conf: {type: lookup}}",
            "missing required key `destination`",
        ),
        (
            "{id: store, conf: {type: lookup, destination: ''}}",
            "conf.destination: is shorter than 1",
        ),
        // sendUrlTemplate field is required
        (
            "{id: send, conf: {searchId: a, mode: metrics}}",
            "missing required key `sendUrlTemplate`",
        ),
        (
            "{id: send, conf: {searchId: a, sendUrlTemplate: '', mode: metrics}}",
            "conf.sendUrlTemplate: is shorter than 1",
        ),
        // sender mode: Cannot read properties of undefined (reading 'createDestination')
        (
            "{id: send, conf: {searchId: a, sendUrlTemplate: a}}",
            "missing required key `mode`",
        ),
        (
            "{id: send, conf: {searchId: a, sendUrlTemplate: a, mode: sender}}",
            "\"sender\" is not one of: \"metrics\"",
        ),
        // `metrics` with `tee` runs as `sender`: the same 'createDestination' error.
        (
            "{id: send, conf: {searchId: a, sendUrlTemplate: a, mode: metrics, tee: true}}",
            "mode `metrics` with `tee: true` runs as `sender`, which Cribl Stream cannot load",
        ),
        // Ruleset type and ID (or full ruleset) are required
        (
            "{id: local_search_ruleset_runner, conf: {rulesetId: a}}",
            "missing required key `rulesetType`",
        ),
        (
            "{id: local_search_ruleset_runner, conf: {rulesetType: datatype}}",
            "needs `rulesetId` or `ruleset`",
        ),
        // stageId field is required
        (
            "{id: join, conf: {fieldConditions: [{leftFieldName: a, rightFieldName: a}]}}",
            "missing required key `stageId`",
        ),
        // Cannot read properties of undefined (reading 'getRepo'), whatever the conf
        (
            "{id: join, conf: {stageId: a, searchJobId: a, \
             fieldConditions: [{leftFieldName: a, rightFieldName: a}]}}",
            "function `join` runs only in Cribl Search",
        ),
        (
            "{id: union, conf: {searchJobId: a, stageIds: [a]}}",
            "function `union` runs only in Cribl Search",
        ),
        // window is not defined; multiple window function declarations with same name: prev
        (
            "{id: window, conf: {eventWindowId: 1, registeredFunctions: [prev]}}",
            "function `window` runs only in Cribl Search",
        ),
        // Missing headers=["cef_version",...]
        ("{id: cef, conf: {}}", "missing required key `header`"),
        (
            "{id: cef, conf: {header: [{value: '1'}]}}",
            "conf.header: has 1 items, fewer than 7",
        ),
        // Invalid headers=a
        (
            "{id: cef, conf: {header: [{name: a, value: '1'}, {name: name, value: '1'}, \
             {name: name, value: '1'}, {name: name, value: '1'}, {name: name, value: '1'}, \
             {name: name, value: '1'}, {name: name, value: '1'}]}}",
            "conf.header[0].name: \"a\" is not one of",
        ),
        // Cannot read properties of undefined (reading 'offsets')
        (
            "{id: auto_timestamp, conf: {timestamps: [{regex: a, strptime: a}]}}",
            "needs `defaultTimezone` when `timestamps` has items",
        ),
        // Invalid arguments - Must specify at least 1 field to lookup!
        (
            "{id: dns_lookup, conf: {reverseLookupFields: []}}",
            "needs a non-empty `dnsLookupFields` or `reverseLookupFields`",
        ),
        // 'Fields to serialize' is required when an order dependent serialization type is
        // specified.
        (
            "{id: serialize, conf: {type: elff}}",
            "type csv, elff or clf needs a non-empty `fields`",
        ),
        // Cannot read properties of undefined (reading 'map')
        (
            "{id: redis, conf: {commands: [{command: get, keyExpr: a}], deploymentType: cluster}}",
            "missing required key `rootNodes`",
        ),
        (
            "{id: redis, conf: {commands: [{command: get, keyExpr: a}], \
             deploymentType: sentinel, masterName: a}}",
            "missing required key `rootNodes`",
        ),
        // Invalid value for compress option: undefined
        (
            "{id: store, conf: {type: lookup, destination: a, compress: '1'}}",
            "\"1\" is not one of: \"true\", \"false\", \"auto\"",
        ),
        // invalid topN for QuickSortProvider (greater than maxEvents)
        (
            "{id: sort, conf: {comparisonExpression: 'true', topN: 57, maxEvents: 18}}",
            "`topN` is 57, more than `maxEvents` (18)",
        ),
        (
            "{id: sort, conf: {comparisonExpression: 'true', topN: 10000, maxEvents: 9999}}",
            "`topN` is 10000, more than `maxEvents` (9999)",
        ),
        (
            "{id: sort, conf: {comparisonExpression: 'true', topN: 2, maxEvents: 1.5}}",
            "`topN` is 2, more than `maxEvents` (1.5)",
        ),
        // targetNames configuration isn't matching the number of sourceFields entries
        (
            "{id: mv_expand, conf: {sourceFields: [a, b, c], targetNames: [a]}}",
            "`targetNames` has 1 items but `sourceFields` has 3",
        ),
        // invalid value for rowLimit in mv-expand configuration
        (
            "{id: mv_expand, conf: {sourceFields: [a], rowLimit: 0}}",
            "`rowLimit` must be a whole number from 1 to 9007199254740991",
        ),
        (
            "{id: mv_expand, conf: {sourceFields: [a], rowLimit: -1}}",
            "`rowLimit` must be a whole number from 1 to 9007199254740991",
        ),
        (
            "{id: mv_expand, conf: {sourceFields: [a], rowLimit: 1.5}}",
            "`rowLimit` must be a whole number from 1 to 9007199254740991",
        ),
    ];
    let failed: Vec<String> = cases
        .iter()
        .filter_map(|(function, want)| {
            let d = function_diags(function);
            (!d.iter().any(|m| m.contains(want)))
                .then(|| format!("{function}: want {want:?}, got {d:?}"))
        })
        .collect();
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn what_cribl_loads_passes() {
    // Cribl 4.21 loaded each of these in preview.
    let cef = format!("{{id: cef, conf: {{header: {CEF_HEADERS}}}}}");
    let cases: &[&str] = &[
        "{id: flatten, conf: {fields: []}}",
        "{id: lookup, conf: {file: a, inFields: [{eventField: a}]}}",
        "{id: sidlookup, conf: {fields: []}}",
        "{id: code, conf: {code: '1'}}",
        "{id: code, conf: {code: ' 1 '}}",
        "{id: regex_filter, conf: {regex: ' '}}",
        "{id: store, conf: {type: lookup, destination: ' '}}",
        "{id: send, conf: {searchId: a, sendUrlTemplate: ' ', mode: metrics}}",
        "{id: send, conf: {searchId: a, sendUrlTemplate: a, mode: metrics, tee: false}}",
        "{id: otlp_traces, conf: {otlpVersion: 0.10.0}}",
        "{id: regex_filter, conf: {regex: /a/}}",
        "{id: handlebars, conf: {templates: [{id: a, content: a, type: a}]}}",
        "{id: store, conf: {type: lookup, destination: a}}",
        "{id: send, conf: {searchId: a, sendUrlTemplate: a, mode: metrics}}",
        "{id: local_search_ruleset_runner, conf: {rulesetType: datatype, rulesetId: a}}",
        "{id: local_search_ruleset_runner, conf: {rulesetType: datatype, ruleset: {}}}",
        &cef,
        "{id: auto_timestamp, conf: {}}",
        "{id: auto_timestamp, conf: {timestamps: []}}",
        "{id: auto_timestamp, conf: {timestamps: [{regex: a, strptime: a}], defaultTimezone: a}}",
        "{id: dns_lookup, conf: {dnsLookupFields: [{}]}}",
        "{id: dns_lookup, conf: {reverseLookupFields: [{inFieldName: a}]}}",
        "{id: serialize, conf: {type: csv, fields: [a]}}",
        "{id: serialize, conf: {type: json}}",
        "{id: mv_expand, conf: {sourceFields: [a, b], targetNames: [c, d]}}",
        "{id: mv_expand, conf: {sourceFields: [a, b]}}",
        "{id: mv_expand, conf: {sourceFields: [a], rowLimit: 1}}",
        "{id: mv_expand, conf: {sourceFields: [a], rowLimit: 5.0}}",
        "{id: store, conf: {type: lookup, destination: a, compress: auto}}",
        "{id: sort, conf: {comparisonExpression: 'true', topN: 18, maxEvents: 18}}",
        "{id: sort, conf: {comparisonExpression: 'true', topN: 57}}",
        // The loader ignores `maxEvents: 0` (sort/index.js `if(t.maxEvents)`).
        "{id: sort, conf: {comparisonExpression: 'true', topN: 57, maxEvents: 0}}",
        "{id: sort, conf: {comparisonExpression: 'true', topN: 0, maxEvents: 5}}",
        // When `topN` and `maxEvents` are both 10000 or more, the loader sets `topN` to 10000.
        "{id: sort, conf: {comparisonExpression: 'true', topN: 10001, maxEvents: 10000}}",
        "{id: sort, conf: {comparisonExpression: 'true', topN: 2e12, maxEvents: 1e12}}",
        "{id: redis, conf: {commands: [{command: get, keyExpr: a}], deploymentType: cluster, \
         rootNodes: [{host: a, port: 1}]}}",
        "{id: redis, conf: {commands: [{command: get, keyExpr: a}], deploymentType: sentinel, \
         masterName: a, rootNodes: [{host: a, port: 1}]}}",
    ];
    let failed: Vec<String> = cases
        .iter()
        .filter_map(|function| {
            let d = function_diags(function);
            (!d.is_empty()).then(|| format!("{function}: got {d:?}"))
        })
        .collect();
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn the_loader_checks_skip_a_disabled_function() {
    // Cribl 4.21 does not load a function with `disabled: true`: each of these, which fails to
    // load when enabled, gave no `failed to load function` error in preview.
    let cases: &[&str] = &[
        "{id: lookup, disabled: true, conf: {file: a}}",
        "{id: flatten, disabled: true, conf: {}}",
        "{id: code, disabled: true, conf: {code: ''}}",
        "{id: send, disabled: true, conf: {searchId: a, sendUrlTemplate: a}}",
        "{id: sort, disabled: true, conf: {comparisonExpression: 'true', topN: 57, maxEvents: 18}}",
        "{id: join, disabled: true, conf: {stageId: a, searchJobId: a, \
         fieldConditions: [{leftFieldName: a, rightFieldName: a}]}}",
        "{id: window, disabled: true, conf: {eventWindowId: 1, registeredFunctions: [prev]}}",
    ];
    let failed: Vec<String> = cases
        .iter()
        .filter_map(|function| {
            let d = function_diags(function);
            (!d.is_empty()).then(|| format!("{function}: got {d:?}"))
        })
        .collect();
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn the_api_schema_still_applies_to_a_disabled_function() {
    let cases: &[(&str, &str)] = &[
        (
            "{id: code, disabled: true, conf: {code: a, fz: 1}}",
            "unknown key `fz`",
        ),
        (
            "{id: flatten, disabled: true, conf: {fields: 1}}",
            "conf.fields: expected array, found integer",
        ),
        (
            "{id: fz_nope, disabled: true}",
            "unknown function `fz_nope`",
        ),
    ];
    for (function, want) in cases {
        let d = function_diags(function);
        assert!(
            d.iter().any(|m| m.contains(want)),
            "{function}: want {want:?}, got {d:?}"
        );
    }
}

#[test]
fn the_loader_checks_apply_to_an_enabled_function() {
    // Cribl 4.21 loads (and fails) these: `disabled: false`, and a function in a disabled group.
    let d = function_diags("{id: lookup, disabled: false, conf: {file: a}}");
    assert!(
        d.iter()
            .any(|m| m.contains("missing required key `inFields`")),
        "{d:?}"
    );
    let conf = "groups:\n  g1: {name: g1, disabled: true}\nfunctions:\n  - {id: lookup, groupId: g1, \
                conf: {file: a}}\n";
    let d: Vec<String> = schema_diags(conf, &[])
        .into_iter()
        .map(|d| d.message)
        .collect();
    assert!(
        d.iter()
            .any(|m| m.contains("missing required key `inFields`")),
        "{d:?}"
    );
}
