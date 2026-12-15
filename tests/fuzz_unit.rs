//! Unit tests for the schema fuzz suite's Docker-free parts.

#[path = "fuzz/batch.rs"]
mod batch;
#[path = "fuzz/corpus.rs"]
mod corpus;
#[path = "fuzz/gen.rs"]
mod generator;
#[path = "fuzz/oracle.rs"]
mod oracle;
#[path = "fuzz/rng.rs"]
mod rng;

use crbl_packer::diag::Diagnostics;
use crbl_packer::schema::{SEARCH_ONLY_FUNCTIONS, check_tree, pattern_matches};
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

/// Whether Cribl Stream cannot load function `id` at all, so the check always warns on it.
fn search_only(id: &str) -> bool {
    SEARCH_ONLY_FUNCTIONS.contains(&id)
}

#[test]
fn baselines_pass_the_check_for_every_function_type() {
    let s = Schema::load();
    for id in s.function_ids() {
        for seed in 0..20 {
            let g = baseline(&s, s.function_schema(&id), &mut Rng::new(seed));
            assert_eq!(g.value["id"], json!(id));
            let diags = diags_for(&g.value);
            if search_only(&id) {
                assert_eq!(diags.len(), 1, "{id} seed {seed}: {diags:?}\n{}", g.value);
                assert!(diags[0].contains("runs only in Cribl Search"), "{diags:?}");
            } else {
                assert!(diags.is_empty(), "{id} seed {seed}: {diags:?}\n{}", g.value);
            }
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
                let known = generator::known_good(&id, &pointer).is_some();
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
fn known_good_strings_match_any_array_index_for_a_star() {
    assert_eq!(
        generator::known_good("aggregation", "/conf/aggregations/2"),
        Some("count()")
    );
    assert_eq!(
        generator::known_good("chain", "/conf/processor"),
        Some("fz_target")
    );
    assert_eq!(
        generator::known_good("aggregation", "/conf/aggregations/x"),
        None
    );
    assert_eq!(
        generator::known_good("aggregation", "/conf/aggregations"),
        None
    );
    assert_eq!(generator::known_good("eval", "/conf/aggregations/0"), None);
}

#[test]
fn every_known_good_string_is_generated_somewhere() {
    let s = Schema::load();
    for (id, pattern, value) in KNOWN_GOOD_STRINGS {
        let found = (0..50).any(|seed| {
            let g = baseline(&s, s.function_schema(id), &mut Rng::new(seed));
            let mut found = Vec::new();
            strings(&g.value, "", &mut found);
            found.iter().any(|(pointer, text)| {
                text == value && generator::known_good(id, pointer) == Some(*value)
            })
        });
        assert!(found, "{id} {pattern} is never generated");
    }
}

#[test]
fn mutations_never_edit_known_good_text() {
    let s = Schema::load();
    for (id, _, _) in KNOWN_GOOD_STRINGS {
        for seed in 0..30 {
            let g = baseline(&s, s.function_schema(id), &mut Rng::new(seed));
            let mut before = Vec::new();
            strings(&g.value, "", &mut before);
            for m in [Mutation::OutsideEnum, Mutation::BreakPattern] {
                let Some((v, what)) = mutate(&g, m, &mut Rng::new(seed)) else {
                    continue;
                };
                for (pointer, text) in &before {
                    if generator::known_good(id, pointer).is_some() {
                        assert_eq!(
                            v.pointer(pointer).and_then(Value::as_str),
                            Some(text.as_str()),
                            "{id} seed {seed}: {what}"
                        );
                    }
                }
            }
        }
    }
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
    // The check's definitions: `schema/cribl.json` and the overlays.
    let defs = Value::Object(crbl_packer::schema::defs().clone());
    let mut patterns = Default::default();
    collect(&defs, &mut patterns);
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

fn two_cases() -> Vec<batch::Case> {
    let s = Schema::load();
    ["eval", "serde"]
        .iter()
        .map(|id| batch::Case {
            id: id.to_string(),
            function: baseline(&s, s.function_schema(id), &mut Rng::new(1)).value,
        })
        .collect()
}

fn yaml_at(tree: &PackTree, path: &str) -> Value {
    serde_yaml_ng::from_slice(tree.get(path).unwrap_or_else(|| panic!("{path}"))).unwrap()
}

#[test]
fn pipeline_pack_routes_each_case_to_its_pipeline() {
    let tree = batch::pipeline_pack("fz_batch", &two_cases());
    let routes = yaml_at(&tree, "default/pipelines/route.yml");
    let routes = routes["routes"].as_array().unwrap();
    assert_eq!(routes.len(), 3);
    assert_eq!(
        routes[0],
        json!({"id": "fz_target", "name": "fz_target", "pipeline": "fz_target",
            "filter": "fz_case=='fz_target'", "final": true, "output": "default"})
    );
    for n in 0..2 {
        let name = format!("fz_{n}");
        assert_eq!(
            routes[n + 1],
            json!({"id": name, "name": name, "pipeline": name,
                "filter": format!("fz_case=='{name}'"), "final": true, "output": "default"})
        );
    }
    let pkg = yaml_at(&tree, "package.json");
    assert_eq!(pkg["name"], json!("fz_batch"));
    let target = yaml_at(&tree, "default/pipelines/fz_target/conf.yml");
    assert_eq!(
        target["functions"],
        json!([{"id": "eval", "filter": "true",
            "conf": {"add": [{"name": "fz_reached", "value": "'fz_target'"}]}}])
    );
    let case = yaml_at(&tree, "default/pipelines/fz_1/conf.yml");
    let fns = case["functions"].as_array().unwrap();
    assert_eq!(fns.len(), 2);
    assert_eq!(fns[0], two_cases()[1].function);
    assert_eq!(
        fns[1],
        json!({"id": "eval", "filter": "true",
            "conf": {"add": [{"name": "fz_reached", "value": "'fz_1'"}]}})
    );
    for (n, c) in two_cases().iter().enumerate() {
        let conf = yaml_at(&tree, &format!("default/pipelines/fz_{n}/conf.yml"));
        assert_eq!(conf["functions"][0], c.function, "fz_{n}");
        assert_eq!(conf["functions"][0]["id"], json!(c.id));
    }
}

#[test]
fn event_ids_match_route_filters_one_for_one() {
    let cases = two_cases();
    let names = batch::pipeline_names(&cases);
    assert_eq!(names, ["fz_0", "fz_1"]);
    let tree = batch::pipeline_pack("fz_batch", &cases);
    let table = yaml_at(&tree, "default/pipelines/route.yml");
    let routes = table["routes"].as_array().unwrap();
    let events = batch::events(&names);
    assert_eq!(events.len(), routes.len());
    for (e, r) in events.iter().zip(routes) {
        let id = e["fz_case"].as_str().unwrap();
        assert_eq!(r["filter"], json!(format!("fz_case=='{id}'")));
        assert_eq!(r["pipeline"], json!(id));
    }
}

#[test]
fn pipeline_pack_passes_the_check_for_valid_cases() {
    let tree = batch::pipeline_pack("fz_batch", &two_cases());
    let mut diags = Diagnostics::default();
    check_tree(&tree, &mut diags);
    assert!(
        diags.sorted_lines().is_empty(),
        "{:?}",
        diags.sorted_lines()
    );
}

#[test]
fn route_pack_and_valid_route_table_pass_the_check() {
    let s = Schema::load();
    for seed in 0..5 {
        let g = batch::valid_route_table(&s, &mut Rng::new(seed));
        let routes = g.value["routes"].as_array().unwrap();
        assert_eq!(routes[0]["filter"], json!("fz_case=='fz_target'"));
        assert_eq!(routes[1]["filter"], json!("fz_case=='fz_route'"));
        assert_eq!(routes[1]["pipeline"], json!("fz_target"));
        let tree = batch::route_pack("fz_routes", &g.value);
        assert!(tree.get("default/pipelines/fz_target/conf.yml").is_some());
        let mut diags = Diagnostics::default();
        check_tree(&tree, &mut diags);
        assert!(
            diags.sorted_lines().is_empty(),
            "{seed}: {:?}",
            diags.sorted_lines()
        );
    }
}

#[test]
fn mutations_never_change_a_route_filter() {
    // The route filter stays valid JavaScript, so Cribl's verdict is about the mutated key.
    let s = Schema::load();
    let mut mutated = 0;
    for seed in 0..40 {
        let g = batch::valid_route_table(&s, &mut Rng::new(seed));
        for m in Mutation::ALL {
            let Some((v, what)) = mutate(&g, m, &mut Rng::new(seed)) else {
                continue;
            };
            mutated += 1;
            for n in 0..2 {
                // A mutation may replace a whole route (or the list) with another type.
                if !v
                    .pointer(&format!("/routes/{n}"))
                    .is_some_and(Value::is_object)
                {
                    continue;
                }
                let pointer = format!("/routes/{n}/filter");
                assert_eq!(
                    v.pointer(&pointer),
                    g.value.pointer(&pointer),
                    "seed {seed} {m:?}: {what}"
                );
            }
        }
    }
    assert!(mutated > 0);
}

#[test]
fn events_put_the_control_first() {
    let events = batch::events(&batch::pipeline_names(&two_cases()));
    assert_eq!(events.len(), 3);
    assert_eq!(events[0]["fz_case"], json!("fz_target"));
    assert_eq!(
        events[2],
        json!({"fz_case": "fz_1", "_raw": "fz", "_time": 1})
    );
}

fn error_line(channel: &str, message: &str, detail: Option<&str>) -> String {
    let mut v = json!({"level": "error", "channel": channel, "message": message});
    if let Some(d) = detail {
        v["error"] = json!({"message": d});
    }
    v.to_string()
}

fn body(reached: &[&str], stderr: &[String]) -> Value {
    let items: Vec<Value> = reached.iter().map(|r| json!({"fz_reached": r})).collect();
    let mut lines = stderr.to_vec();
    lines.insert(0, json!({"level": "info", "message": "ok"}).to_string());
    json!({"items": items, "stderr": lines.join("\n")})
}

fn ids() -> Vec<String> {
    batch::pipeline_names(&two_cases())
}

#[test]
fn a_failed_function_is_rejected_with_its_reason() {
    let line = error_line(
        "pipe:fz_1",
        "failed to load function",
        Some("could not find function, id=parser"),
    );
    let p = oracle::parse_preview(&body(&["fz_target", "fz_0"], &[line]));
    let v = oracle::pipeline_verdicts(&p, &ids()).unwrap();
    assert_eq!(v["fz_0"], oracle::Verdict::Accepted);
    assert_eq!(
        v["fz_1"],
        oracle::Verdict::Rejected(
            "failed to load function: could not find function, id=parser".into()
        )
    );
}

#[test]
fn errors_for_other_pipelines_are_ignored() {
    let line = error_line("pipe:fz_99", "failed to load function", Some("x"));
    let p = oracle::parse_preview(&body(&["fz_target"], &[line]));
    let v = oracle::pipeline_verdicts(&p, &ids()).unwrap();
    assert!(v.values().all(|v| *v == oracle::Verdict::Accepted));
    assert_eq!(v.len(), 2);
}

#[test]
fn missing_control_is_an_infrastructure_error() {
    let p = oracle::parse_preview(&body(&["fz_0"], &[]));
    assert!(oracle::pipeline_verdicts(&p, &ids()).is_err());
}

#[test]
fn a_route_table_error_rejects_the_route_case() {
    let line = error_line("pipelineMgr", "bad route", Some("boom"));
    let p = oracle::parse_preview(&body(&["fz_target"], &[line]));
    assert_eq!(
        oracle::route_verdict(&p),
        oracle::Verdict::Rejected("pipelineMgr: bad route: boom".into())
    );
    let clean = oracle::parse_preview(&body(&["fz_target"], &[]));
    assert_eq!(oracle::route_verdict(&clean), oracle::Verdict::Accepted);
}

#[test]
fn environment_entry_needs_matching_error_text() {
    let table = [("lookup", "needs a lookup file", "ENOENT")];
    assert_eq!(
        oracle::excused(&table, "lookup", "failed: ENOENT: no such file"),
        Some("needs a lookup file")
    );
    assert_eq!(
        oracle::excused(&table, "lookup", "Cannot read properties"),
        None
    );
    assert_eq!(oracle::excused(&table, "eval", "ENOENT"), None);
}

#[test]
#[should_panic(expected = "has no error text")]
fn an_environment_entry_without_error_text_is_refused() {
    let table = [("lookup", "needs a lookup file", "")];
    oracle::excused(&table, "lookup", "anything at all");
}
