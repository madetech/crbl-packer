//! Unit tests for the schema fuzz suite's Docker-free parts.

#[path = "fuzz/corpus.rs"]
mod corpus;
#[path = "fuzz/gen.rs"]
mod generator;
#[path = "fuzz/rng.rs"]
mod rng;

use crbl_packer::diag::Diagnostics;
use crbl_packer::schema::{check_tree, pattern_matches};
use crbl_packer::tree::PackTree;
use generator::{KNOWN_GOOD_STRINGS, Mutation, PATTERN_VALUES, Schema, Site, baseline, mutate};
use rng::Rng;
use serde_json::{Value, json};

/// The function a test puts in a pipeline beside the one under test.
fn marker() -> Value {
    json!({"id": "eval", "filter": "true", "conf": {"add": [{"name": "fz_reached", "value": "'fz_0'"}]}})
}

fn diags_for(function: &Value) -> Vec<String> {
    let conf = json!({"functions": [function, marker()]});
    let mut tree = PackTree::new();
    tree.insert(
        "default/pipelines/fz_0/conf.yml",
        serde_yaml_ng::to_string(&conf).unwrap().into_bytes(),
    );
    let mut diags = Diagnostics::default();
    check_tree(&tree, &mut diags);
    diags.sorted_lines()
}

#[test]
fn same_seed_same_sequence() {
    let mut a = Rng::new(7);
    let mut b = Rng::new(7);
    let mut c = Rng::new(8);
    let xs: Vec<u64> = (0..100).map(|_| a.next_u64()).collect();
    let ys: Vec<u64> = (0..100).map(|_| b.next_u64()).collect();
    let zs: Vec<u64> = (0..100).map(|_| c.next_u64()).collect();
    assert_eq!(xs, ys);
    assert_ne!(xs, zs);
}

#[test]
fn every_function_type_is_known() {
    let ids = Schema::load().function_ids();
    assert_eq!(ids.len(), 73);
    for id in ["eval", "serde", "chain"] {
        assert!(ids.iter().any(|i| i == id), "{id}");
    }
}

#[test]
fn baselines_pass_the_check_for_every_function_type() {
    let s = Schema::load();
    for id in s.function_ids() {
        for seed in 0..5 {
            let g = baseline(&s, s.function_schema(&id), &mut Rng::new(seed));
            assert_eq!(g.value["id"], json!(id));
            let diags = diags_for(&g.value);
            assert!(diags.is_empty(), "{id} seed {seed}: {diags:?}\n{}", g.value);
        }
    }
}

#[test]
fn baselines_never_set_disabled_or_final() {
    let s = Schema::load();
    for id in s.function_ids() {
        for seed in 0..5 {
            let g = baseline(&s, s.function_schema(&id), &mut Rng::new(seed));
            assert!(g.value.get("disabled").is_none(), "{id} seed {seed}");
            assert!(g.value.get("final").is_none(), "{id} seed {seed}");
        }
    }
}

fn strings(v: &Value, pointer: &str, out: &mut Vec<(String, String)>) {
    match v {
        Value::String(s) => out.push((pointer.to_string(), s.clone())),
        Value::Array(xs) => xs
            .iter()
            .enumerate()
            .for_each(|(i, x)| strings(x, &format!("{pointer}/{i}"), out)),
        Value::Object(m) => m
            .iter()
            .for_each(|(k, x)| strings(x, &format!("{pointer}/{k}"), out)),
        _ => {}
    }
}

fn site<'a>(sites: &'a [Site], pointer: &str) -> &'a Site {
    sites.iter().find(|s| s.pointer == pointer).unwrap()
}

#[test]
fn generated_strings_come_from_the_pool() {
    let s = Schema::load();
    let mut checked = 0;
    for id in s.function_ids() {
        for seed in 0..5 {
            let g = baseline(&s, s.function_schema(&id), &mut Rng::new(seed));
            let mut found = Vec::new();
            strings(&g.value, "", &mut found);
            for (pointer, text) in found {
                let schema = &site(&g.sites, &pointer).schema;
                let known = KNOWN_GOOD_STRINGS
                    .iter()
                    .any(|(f, p, _)| *f == id && *p == pointer);
                if schema.get("enum").is_some() || schema.get("pattern").is_some() || known {
                    continue;
                }
                assert!(
                    ["a", "true", "'x'", "1"].contains(&text.as_str()),
                    "{id} {pointer}: {text:?}"
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 100, "{checked}");
}

#[test]
fn every_mutation_applies_somewhere() {
    let s = Schema::load();
    for m in Mutation::ALL {
        let applies = s.function_ids().iter().any(|id| {
            (0..20).any(|seed| {
                let g = baseline(&s, s.function_schema(id), &mut Rng::new(seed));
                mutate(&g, m, &mut Rng::new(seed)).is_some()
            })
        });
        assert!(applies, "{m:?}");
    }
}

#[test]
fn mutations_change_the_value() {
    let s = Schema::load();
    for m in Mutation::ALL {
        for id in s.function_ids() {
            let g = baseline(&s, s.function_schema(&id), &mut Rng::new(3));
            if let Some((v, what)) = mutate(&g, m, &mut Rng::new(3)) {
                assert_ne!(v, g.value, "{m:?} {id}: {what}");
                assert!(!what.is_empty());
            }
        }
    }
}

#[test]
fn remove_required_on_chain_removes_processor() {
    let s = Schema::load();
    let g = baseline(&s, s.function_schema("chain"), &mut Rng::new(1));
    let (v, what) = (0..50)
        .filter_map(|seed| mutate(&g, Mutation::RemoveRequired, &mut Rng::new(seed)))
        .find(|(_, what)| what.contains("conf.processor"))
        .expect("conf.processor is removed for some seed");
    assert_eq!(what, "removed required conf.processor");
    assert!(v.pointer("/conf/processor").is_none());
    assert!(g.value.pointer("/conf/processor").is_some());
    assert!(diags_for(&v).iter().any(|d| d.contains("processor")));
}

#[test]
fn unknown_function_id_changes_only_id() {
    let s = Schema::load();
    let g = baseline(&s, s.function_schema("eval"), &mut Rng::new(2));
    let (v, _) = mutate(&g, Mutation::UnknownFunctionId, &mut Rng::new(2)).unwrap();
    let mut before = g.value.clone();
    let mut after = v.clone();
    let new_id = after["id"].take();
    before["id"].take();
    assert_eq!(before, after);
    assert!(!s.function_ids().iter().any(|i| json!(i) == new_id));
    assert!(!diags_for(&v).is_empty());
}

#[test]
fn mutations_are_warned_by_the_check() {
    // The check should see every mutation kind that the schema can express, for at least one case.
    let s = Schema::load();
    for m in Mutation::ALL {
        let warned = s.function_ids().iter().any(|id| {
            (0..10).any(|seed| {
                let g = baseline(&s, s.function_schema(id), &mut Rng::new(seed));
                mutate(&g, m, &mut Rng::new(seed)).is_some_and(|(v, _)| !diags_for(&v).is_empty())
            })
        });
        assert!(warned, "{m:?}");
    }
}

#[test]
fn pattern_table_covers_every_schema_pattern() {
    fn collect(v: &Value, out: &mut std::collections::BTreeSet<String>) {
        match v {
            Value::Object(m) => {
                if let Some(Value::String(p)) = m.get("pattern") {
                    out.insert(p.clone());
                }
                m.values().for_each(|x| collect(x, out));
            }
            Value::Array(xs) => xs.iter().for_each(|x| collect(x, out)),
            _ => {}
        }
    }
    let raw =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/schema/cribl.json")).unwrap();
    let mut patterns = Default::default();
    collect(&serde_json::from_str(&raw).unwrap(), &mut patterns);
    assert!(!patterns.is_empty());
    for p in &patterns {
        let (_, valid, invalid) = PATTERN_VALUES
            .iter()
            .find(|(q, _, _)| q == p)
            .unwrap_or_else(|| panic!("no PATTERN_VALUES row for {p}"));
        assert_eq!(pattern_matches(p, valid), Some(true), "{p} valid {valid:?}");
        assert_eq!(
            pattern_matches(p, invalid),
            Some(false),
            "{p} invalid {invalid:?}"
        );
    }
}

fn sample(kind: corpus::Kind, case: Value) -> corpus::CorpusCase {
    corpus::CorpusCase {
        cribl: "4.21.0-test".into(),
        kind,
        reason: "because".into(),
        case,
    }
}

#[test]
fn corpus_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let a = sample(corpus::Kind::Pipeline, json!({"id": "parser", "conf": {}}));
    let b = sample(corpus::Kind::Routes, json!({"id": "default", "routes": []}));
    let pa = corpus::write(dir.path(), &a).unwrap();
    let pb = corpus::write(dir.path(), &b).unwrap();
    let mut expected = vec![(pa, a), (pb, b)];
    expected.sort_by(|x, y| x.0.cmp(&y.0));
    assert_eq!(corpus::read_all(dir.path()), expected);
}

#[test]
fn writing_the_same_case_twice_gives_one_file() {
    let dir = tempfile::tempdir().unwrap();
    let c = sample(corpus::Kind::Pipeline, json!({"id": "parser", "conf": {}}));
    let first = corpus::write(dir.path(), &c).unwrap();
    let second = corpus::write(dir.path(), &c).unwrap();
    assert_eq!(first, second);
    assert_eq!(corpus::read_all(dir.path()).len(), 1);
}

#[test]
fn file_name_is_function_id_and_hash() {
    let hex8 = |name: &str, stem: &str| {
        let hash = name
            .strip_prefix(&format!("{stem}-"))
            .and_then(|r| r.strip_suffix(".yml"))
            .unwrap_or_else(|| panic!("{name}"));
        assert_eq!(hash.len(), 8, "{name}");
        assert!(hash.chars().all(|c| c.is_ascii_hexdigit()), "{name}");
    };
    let p = sample(corpus::Kind::Pipeline, json!({"id": "parser", "conf": {}}));
    hex8(&corpus::file_name(&p), "parser");
    let r = sample(corpus::Kind::Routes, json!({"id": "default", "routes": []}));
    hex8(&corpus::file_name(&r), "routes");
    let other = sample(
        corpus::Kind::Pipeline,
        json!({"id": "parser", "conf": {"x": 1}}),
    );
    assert_ne!(corpus::file_name(&p), corpus::file_name(&other));
}
