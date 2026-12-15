//! Packs that hold many fuzz cases at once, and the events that exercise them.
#![allow(dead_code)]

use crbl_packer::tree::PackTree;
use serde_json::{Value, json};

use crate::generator::{Generated, Schema, Site, baseline};
use crate::rng::Rng;

/// The pipeline and event id of the control that proves Cribl evaluated the batch at all.
pub const TARGET: &str = "fz_target";
/// The event id the generated route matches.
pub const ROUTE_CASE: &str = "fz_route";

/// One function under test.
pub struct Case {
    /// The function type id (for reporting). Not a pipeline name; see `pipeline_name`.
    pub id: String,
    pub function: Value,
}

/// The pipeline, route and event id of case `n` in a batch: the one place the name is built.
pub fn pipeline_name(n: usize) -> String {
    format!("fz_{n}")
}

/// The pipeline names of `cases`, in order; pass these to `events` and `pipeline_verdicts`.
pub fn pipeline_names(cases: &[Case]) -> Vec<String> {
    (0..cases.len()).map(pipeline_name).collect()
}

fn marker(pipeline: &str) -> Value {
    json!({"id": "eval", "filter": "true", "conf": {"add": [
        {"name": "fz_reached", "value": format!("'{pipeline}'")}]}})
}

fn yaml(v: &Value) -> Vec<u8> {
    serde_yaml_ng::to_string(v)
        .expect("a Value serialises")
        .into_bytes()
}

fn control_route() -> Value {
    json!({"id": TARGET, "name": TARGET, "pipeline": TARGET,
        "filter": format!("fz_case=='{TARGET}'"), "final": true, "output": "default"})
}

fn base_tree(pack_id: &str, routes: &Value) -> PackTree {
    let mut tree = PackTree::new();
    tree.insert(
        "package.json",
        json!({"name": pack_id, "version": "0.0.1"})
            .to_string()
            .into_bytes(),
    );
    tree.insert(
        "default/pipelines/fz_target/conf.yml",
        yaml(&json!({"functions": [marker(TARGET)]})),
    );
    tree.insert("default/pipelines/route.yml", yaml(routes));
    tree
}

/// A pack with one pipeline `fz_<n>` per case (the case plus a marker) and a route per pipeline.
pub fn pipeline_pack(pack_id: &str, cases: &[Case]) -> PackTree {
    let mut routes = vec![control_route()];
    let mut pipelines = Vec::new();
    for (n, case) in cases.iter().enumerate() {
        let name = pipeline_name(n);
        routes.push(json!({"id": name, "name": name, "pipeline": name,
            "filter": format!("fz_case=='{name}'"), "final": true, "output": "default"}));
        pipelines.push((
            name.clone(),
            json!({"functions": [case.function, marker(&name)]}),
        ));
    }
    let mut tree = base_tree(pack_id, &json!({"id": "default", "routes": routes}));
    for (name, conf) in pipelines {
        tree.insert(format!("default/pipelines/{name}/conf.yml"), yaml(&conf));
    }
    tree
}

/// A pack whose route table is `routes`, with only the `fz_target` pipeline.
pub fn route_pack(pack_id: &str, routes: &Value) -> PackTree {
    base_tree(pack_id, routes)
}

/// A route table: the control route, then one generated route aimed at `fz_target`.
pub fn valid_route_table(s: &Schema, rng: &mut Rng) -> Generated {
    let g = baseline(s, s.route_schema(), rng);
    let mut route = g.value;
    route["filter"] = json!(format!("fz_case=='{ROUTE_CASE}'"));
    route["pipeline"] = json!(TARGET);
    Generated {
        value: json!({"id": "default", "routes": [control_route(), route]}),
        sites: g
            .sites
            .into_iter()
            .map(|site| Site {
                pointer: format!("/routes/1{}", site.pointer),
                schema: site.schema,
            })
            .collect(),
    }
}

fn event(id: &str) -> Value {
    json!({"fz_case": id, "_raw": "fz", "_time": 1})
}

/// One event per id, after the control event.
pub fn events(ids: &[String]) -> Vec<Value> {
    std::iter::once(TARGET)
        .chain(ids.iter().map(String::as_str))
        .map(event)
        .collect()
}
