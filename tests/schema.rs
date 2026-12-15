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
