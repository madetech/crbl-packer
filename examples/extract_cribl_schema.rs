//! Extracts the schemas `crbl-packer` checks packs against from Cribl's OpenAPI spec.
//!
//! cargo run --example extract_cribl_schema -- <upstream-openapi.yml> > schema/cribl.json
//!
//! The spec is `upstream-openapi.yml` in github.com/criblio/terraform-provider-criblio. Take the
//! copy whose `info.version` matches `tests/e2e/CRIBL_IMAGE`. Output: `{"version", "$defs"}`,
//! where `$defs` holds every component schema reachable from `Pipeline` and `Routes`, with
//! `$ref`s rewritten to `#/$defs/<name>` and annotation-only keywords removed. Output is sorted,
//! so the same spec always gives the same bytes. It stops if those schemas use a keyword that
//! `crbl_packer::schema::KEYWORDS` does not list: the validator would ignore it.

use std::collections::{BTreeMap, BTreeSet};

use crbl_packer::schema::KEYWORDS;
use serde_json::{Map, Value};

const ROOTS: &[&str] = &["Pipeline", "Routes"];
const REF_PREFIX: &str = "#/components/schemas/";
/// Keywords that never change whether a value is valid.
const ANNOTATIONS: &[&str] = &[
    "title",
    "description",
    "examples",
    "example",
    "default",
    "format",
    "readOnly",
    "writeOnly",
    "deprecated",
    "discriminator",
];

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: extract_cribl_schema <upstream-openapi.yml>");
    let text = std::fs::read_to_string(&path).expect("read spec");
    let spec: Value = serde_yaml_ng::from_str(&text).expect("parse spec");
    let version = spec["info"]["version"]
        .as_str()
        .expect("info.version")
        .to_string();
    let all = spec["components"]["schemas"]
        .as_object()
        .expect("components.schemas");

    let mut seen = BTreeSet::new();
    let mut stack: Vec<String> = ROOTS.iter().map(|s| s.to_string()).collect();
    let mut defs = BTreeMap::new();
    let mut unsupported = BTreeSet::new();
    while let Some(name) = stack.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        let schema = all
            .get(&name)
            .unwrap_or_else(|| panic!("missing schema {name}"));
        let mut refs = Vec::new();
        defs.insert(name, clean(schema, &mut refs, &mut unsupported));
        stack.extend(refs);
    }

    assert!(
        unsupported.is_empty(),
        "the validator does not apply these keywords: {unsupported:?}; add them to src/schema.rs"
    );
    let mut out = Map::new();
    out.insert("version".into(), Value::String(version));
    out.insert(
        "$defs".into(),
        Value::Object(defs.into_iter().collect::<Map<_, _>>()),
    );
    println!(
        "{}",
        serde_json::to_string(&Value::Object(out)).expect("json")
    );
}

/// Copies a schema without annotations, rewriting `$ref`s and collecting their targets.
/// Keys under `properties` are property names, not keywords, so they are always kept.
fn clean(v: &Value, refs: &mut Vec<String>, unsupported: &mut BTreeSet<String>) -> Value {
    match v {
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, val) in m {
                if k.starts_with("x-") || ANNOTATIONS.contains(&k.as_str()) {
                    continue;
                }
                if !KEYWORDS.contains(&k.as_str()) {
                    unsupported.insert(k.clone());
                }
                let new = match (k.as_str(), val) {
                    ("$ref", Value::String(r)) => {
                        let name = r
                            .strip_prefix(REF_PREFIX)
                            .unwrap_or_else(|| panic!("unexpected $ref {r}"));
                        refs.push(name.to_string());
                        Value::String(format!("#/$defs/{name}"))
                    }
                    ("properties", Value::Object(props)) => Value::Object(
                        props
                            .iter()
                            .map(|(p, s)| (p.clone(), clean(s, refs, unsupported)))
                            .collect(),
                    ),
                    _ => clean(val, refs, unsupported),
                };
                out.insert(k.clone(), new);
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| clean(x, refs, unsupported)).collect()),
        other => other.clone(),
    }
}
