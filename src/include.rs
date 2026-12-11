//! Splices `@include` placeholder functions into a parent pipeline.

use std::collections::BTreeSet;

use serde_yaml_ng::{Mapping, Value};

use crate::diag::{Code, Diag, Diagnostics};
use crate::layout::{SEP, pipeline_conf};
use crate::resolve::DepIndex;
use crate::tree::PackTree;
use crate::yaml;

pub const PLACEHOLDER_ID: &str = "@include";
/// Prefix of the internal field holding a placeholder filter's value.
pub const FLAG_PREFIX: &str = "__crblpacker_inc_";

fn key(s: &str) -> Value {
    Value::String(s.to_owned())
}

fn str_field<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

/// A function's `filter` as expression text: scalars are stringified (`false` -> `"false"`);
/// `Ok(None)` if absent or null; `Err` for a sequence, mapping or tagged value.
fn filter_text(f: &Value) -> Result<Option<String>, ()> {
    match f.get("filter") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(Value::Bool(b)) => Ok(Some(b.to_string())),
        Some(Value::Number(n)) => Ok(Some(n.to_string())),
        Some(_) => Err(()),
    }
}

fn is_true(v: &Value, k: &str) -> bool {
    v.get(k).and_then(Value::as_bool) == Some(true)
}

struct Ctx<'a> {
    file: &'a str,
    host: &'a str,
    index: &'a DepIndex,
    out: &'a PackTree,
    parent_groups: BTreeSet<String>,
    disabled_groups: BTreeSet<String>,
    added: Mapping,
    done: BTreeSet<String>,
}

/// Splices one placeholder. Returns the replacement functions, or `None` after reporting.
fn expand(ph: &Value, n: usize, cx: &mut Ctx, diags: &mut Diagnostics) -> Option<Vec<Value>> {
    let (file, index, out) = (cx.file, cx.index, cx.out);
    let desc = format!("`@include` #{n}");
    if is_true(ph, "final") {
        diags.push(Diag::new(
            Code::IncludeFinal,
            Some(file),
            format!("{desc} must not be `final: true`"),
        ));
        return None;
    }
    let from = ph.get("conf").and_then(|c| str_field(c, "from"));
    let pipe = ph.get("conf").and_then(|c| str_field(c, "pipeline"));
    let (Some(from), Some(pipe)) = (from, pipe) else {
        diags.push(Diag::new(
            Code::MalformedRef,
            Some(file),
            format!("{desc} needs `conf.from` and `conf.pipeline`"),
        ));
        return None;
    };
    let vid = match index.pipeline(from, pipe) {
        Ok(v) => v,
        Err(code) => {
            diags.push(Diag::new(
                code,
                Some(file),
                format!("cannot resolve {desc} (from `{from}`, pipeline `{pipe}`)"),
            ));
            return None;
        }
    };
    let path = pipeline_conf(&vid);
    let Some(bytes) = out.get(&path) else {
        diags.push(Diag::new(
            Code::UnknownPipeline,
            Some(file),
            format!("{desc}: vendored pipeline `{vid}` has no conf.yml (`{path}` missing)"),
        ));
        return None;
    };
    let dep = yaml::parse(bytes, &path, diags)?;

    // Group definitions, namespaced; checked against the parent's pre-splice groups.
    let mut new_groups = Vec::new();
    if let Some(g) = dep.get("groups").and_then(Value::as_mapping) {
        for (k, v) in g {
            let name = format!("{vid}{SEP}{}", k.as_str().unwrap_or_default());
            if cx.parent_groups.contains(&name) {
                diags.push(Diag::new(
                    Code::Collision,
                    Some(file),
                    format!("{desc}: group `{name}` already exists in the parent pipeline"),
                ));
                return None;
            }
            new_groups.push((key(&name), v.clone()));
        }
    }
    if cx.done.insert(vid.clone()) {
        cx.added.extend(new_groups);
    }

    let ph_group = str_field(ph, "groupId");
    // Only an absent filter or `true` is unfiltered.
    let filter = match filter_text(ph) {
        Ok(f) => f.filter(|f| f != "true"),
        Err(()) => {
            diags.push(Diag::new(
                Code::MalformedRef,
                Some(file),
                format!("{desc} has a non-scalar `filter`"),
            ));
            return None;
        }
    };
    // Unique pack-wide: the host pipeline id is unique, and `vendor()` prefixes the alias.
    // Ids and aliases may contain `-`, so the flag is read as `__e['<flag>']` and the Eval
    // name is single-quoted (both verified against Cribl).
    let flag = format!("{FLAG_PREFIX}{}{SEP}{n}", cx.host);
    let flag_ref = format!("__e['{flag}']");
    let mut res = Vec::new();
    if let Some(f) = &filter {
        let mut ev = Mapping::new();
        ev.insert(key("id"), key("eval"));
        ev.insert(key("filter"), key("true"));
        let mut add = Mapping::new();
        // Quoted: Cribl's Eval silently sets nothing for an unquoted name containing `-`.
        add.insert(key("name"), key(&format!("'{flag}'")));
        // Newlines so a trailing `//` comment in the filter cannot swallow the `)`.
        add.insert(key("value"), key(&format!("!!(\n{f}\n)")));
        let mut conf = Mapping::new();
        conf.insert(key("add"), Value::Sequence(vec![Value::Mapping(add)]));
        ev.insert(key("conf"), Value::Mapping(conf));
        if let Some(g) = ph_group {
            ev.insert(key("groupId"), key(g));
        }
        res.push(Value::Mapping(ev));
    }
    let funcs = dep.get("functions").and_then(Value::as_sequence);
    for (i, f) in funcs.into_iter().flatten().enumerate() {
        let mut f = f.clone();
        if filter.is_some() {
            let Ok(own) = filter_text(&f) else {
                diags.push(Diag::new(
                    Code::MalformedRef,
                    Some(file),
                    format!("{desc}: function #{i} of `{vid}` has a non-scalar `filter`"),
                ));
                return None;
            };
            let own = own.unwrap_or_else(|| "true".to_owned());
            if let Some(m) = f.as_mapping_mut() {
                m.insert(key("filter"), key(&format!("{flag_ref} && (\n{own}\n)")));
            }
        }
        if let Some(m) = f.as_mapping_mut() {
            let gid = m.get("groupId").and_then(Value::as_str).map(str::to_owned);
            match (gid, ph_group) {
                (Some(g), _) => {
                    m.insert(key("groupId"), key(&format!("{vid}{SEP}{g}")));
                }
                (None, Some(g)) => {
                    m.insert(key("groupId"), key(g));
                }
                _ => {}
            }
        }
        res.push(f);
    }
    Some(res)
}

/// Replaces every `@include` in conf.functions of pipeline `host`. Returns true if conf changed.
pub fn splice_includes(
    conf: &mut Value,
    file: &str,
    host: &str,
    index: &DepIndex,
    out: &PackTree,
    diags: &mut Diagnostics,
) -> bool {
    let Some(funcs) = conf.get("functions").and_then(Value::as_sequence) else {
        return false;
    };
    if !funcs
        .iter()
        .any(|f| str_field(f, "id") == Some(PLACEHOLDER_ID))
    {
        return false;
    }
    let parent_groups: BTreeSet<String> = conf
        .get("groups")
        .and_then(Value::as_mapping)
        .map(|g| {
            g.keys()
                .filter_map(|k| k.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();

    let disabled_groups: BTreeSet<String> = conf
        .get("groups")
        .and_then(Value::as_mapping)
        .map(|g| {
            g.iter()
                .filter(|(_, v)| is_true(v, "disabled"))
                .filter_map(|(k, _)| k.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let mut cx = Ctx {
        file,
        host,
        index,
        out,
        parent_groups,
        disabled_groups,
        added: Mapping::new(),
        done: BTreeSet::new(),
    };
    let mut result = Vec::new();
    let mut n = 0;
    for f in funcs {
        if str_field(f, "id") != Some(PLACEHOLDER_ID) {
            result.push(f.clone());
            continue;
        }
        let idx = n;
        n += 1;
        let in_disabled_group =
            str_field(f, "groupId").is_some_and(|g| cx.disabled_groups.contains(g));
        if is_true(f, "disabled") || in_disabled_group {
            continue;
        }
        if let Some(r) = expand(f, idx, &mut cx, diags) {
            result.extend(r);
        }
    }
    conf["functions"] = Value::Sequence(result);
    let added = cx.added;
    if !added.is_empty() {
        match conf.get_mut("groups").and_then(Value::as_mapping_mut) {
            Some(g) => g.extend(added),
            None => conf["groups"] = Value::Mapping(added),
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vendor::VendoredDep;

    const LEAF: &str = "groups: {g1: {name: Enrich}}\n\
        functions:\n\
        - {id: eval, filter: \"true\", conf: {add: [{name: a, value: \"1\"}]}}\n\
        - {id: lookup, filter: \"x>1\", groupId: g1, conf: {file: leaf__hosts.csv}}\n";

    const PARENT: &str = "groups: {pg: {name: Parent}}\n\
        functions:\n\
        - {id: eval, conf: {add: [{name: before, value: \"1\"}]}}\n\
        - {id: \"@include\", conf: {from: leaf, pipeline: normalize}}\n\
        - {id: \"@include\", disabled: true, conf: {from: leaf, pipeline: normalize}}\n\
        - {id: \"@include\", filter: \"hostname!=null\", groupId: pg, conf: {from: leaf, pipeline: normalize}}\n";

    fn index() -> DepIndex {
        DepIndex::new(vec![VendoredDep {
            alias: "leaf".into(),
            pipelines: ["normalize".to_string()].into(),
            lookups: Default::default(),
        }])
    }

    fn out() -> PackTree {
        let mut t = PackTree::new();
        t.insert(pipeline_conf("leaf__normalize"), LEAF.as_bytes().to_vec());
        t
    }

    fn run(parent: &str) -> (Value, bool, Diagnostics) {
        let mut conf: Value = serde_yaml_ng::from_str(parent).unwrap();
        let mut d = Diagnostics::default();
        let changed = splice_includes(&mut conf, "f", "main", &index(), &out(), &mut d);
        (conf, changed, d)
    }

    fn codes(d: &Diagnostics) -> Vec<Code> {
        d.items.iter().map(|i| i.code).collect()
    }

    #[test]
    fn splices_per_rules() {
        let (conf, changed, d) = run(PARENT);
        assert!(changed);
        assert!(d.items.is_empty(), "{:?}", d.items);
        let f = conf["functions"].as_sequence().unwrap();
        assert_eq!(f.len(), 6);
        assert_eq!(f[1]["id"], "eval");
        assert_eq!(f[1]["filter"], "true");
        assert!(f[1].get("groupId").is_none());
        assert_eq!(f[2]["id"], "lookup");
        assert_eq!(f[2]["filter"], "x>1");
        assert_eq!(f[2]["groupId"], "leaf__normalize__g1");
        assert_eq!(f[3]["id"], "eval");
        assert_eq!(f[3]["filter"], "true");
        assert_eq!(f[3]["groupId"], "pg");
        let add = &f[3]["conf"]["add"][0];
        assert_eq!(add["name"], "'__crblpacker_inc_main__2'");
        assert_eq!(add["value"], "!!(\nhostname!=null\n)");
        let flag = "__e['__crblpacker_inc_main__2']";
        assert_eq!(f[4]["filter"], format!("{flag} && (\ntrue\n)"));
        assert_eq!(f[4]["groupId"], "pg");
        assert_eq!(f[5]["filter"], format!("{flag} && (\nx>1\n)"));
        assert_eq!(f[5]["groupId"], "leaf__normalize__g1");
        let g = conf["groups"].as_mapping().unwrap();
        let keys: Vec<_> = g.keys().map(|k| k.as_str().unwrap()).collect();
        assert_eq!(keys, ["pg", "leaf__normalize__g1"]);
        assert_eq!(conf["groups"]["leaf__normalize__g1"]["name"], "Enrich");
    }

    #[test]
    fn include_in_disabled_group_splices_nothing() {
        let p = "groups: {pg: {name: P, disabled: true}}\nfunctions:\n- {id: \"@include\", groupId: pg, conf: {from: leaf, pipeline: normalize}}\n";
        let (conf, changed, d) = run(p);
        assert!(changed);
        assert!(d.items.is_empty());
        assert!(conf["functions"].as_sequence().unwrap().is_empty());
        assert_eq!(conf["groups"].as_mapping().unwrap().len(), 1);
    }

    #[test]
    fn vendored_flags_are_spliced_unchanged() {
        let mut t = out();
        let own = "__crblpacker_inc_leaf__normalize__0";
        let inner = format!(
            "functions:\n\
            - {{id: eval, filter: \"true\", conf: {{add: [{{name: {own}, value: \"!!(A)\"}}]}}}}\n\
            - {{id: eval, filter: \"__e['{own}'] && (x)\", conf: {{add: [{{name: k, value: \"{own}\"}}]}}}}\n"
        );
        t.insert(pipeline_conf("leaf__normalize"), inner.into_bytes());
        let p = "functions:\n- {id: \"@include\", filter: B, conf: {from: leaf, pipeline: normalize}}\n";
        let mut conf: Value = serde_yaml_ng::from_str(p).unwrap();
        let mut d = Diagnostics::default();
        splice_includes(&mut conf, "f", "main", &index(), &t, &mut d);
        assert!(d.items.is_empty(), "{:?}", d.items);
        let f = conf["functions"].as_sequence().unwrap();
        let host = "__e['__crblpacker_inc_main__0']";
        assert_eq!(f[0]["conf"]["add"][0]["name"], "'__crblpacker_inc_main__0'");
        assert_eq!(f[1]["conf"]["add"][0]["name"], own);
        assert_eq!(f[1]["filter"], format!("{host} && (\ntrue\n)"));
        assert_eq!(
            f[2]["filter"],
            format!("{host} && (\n__e['{own}'] && (x)\n)")
        );
        assert_eq!(f[2]["conf"]["add"][0]["value"], own);
    }

    #[test]
    fn flag_names_include_host_pipeline() {
        let p = "functions:\n- {id: \"@include\", filter: B, conf: {from: leaf, pipeline: normalize}}\n";
        for host in ["main", "main-flow", "mid__a"] {
            let mut conf: Value = serde_yaml_ng::from_str(p).unwrap();
            let mut d = Diagnostics::default();
            splice_includes(&mut conf, "f", host, &index(), &out(), &mut d);
            let name = &conf["functions"][0]["conf"]["add"][0]["name"];
            assert_eq!(name, &Value::from(format!("'__crblpacker_inc_{host}__0'")));
        }
    }

    fn one(filter: &str) -> (Value, Diagnostics) {
        let p = format!(
            "functions:\n- {{id: \"@include\", filter: {filter}, conf: {{from: leaf, pipeline: normalize}}}}\n"
        );
        let (conf, _, d) = run(&p);
        (conf, d)
    }

    #[test]
    fn scalar_placeholder_filters_are_stringified() {
        for (yaml, text) in [
            ("false", "false"),
            ("0", "0"),
            ("1.5", "1.5"),
            ("'x==1'", "x==1"),
        ] {
            let (conf, d) = one(yaml);
            assert!(d.items.is_empty(), "{yaml}: {:?}", d.items);
            let f = conf["functions"].as_sequence().unwrap();
            assert_eq!(f.len(), 3, "{yaml}: guard eval plus two spliced functions");
            assert_eq!(
                f[0]["conf"]["add"][0]["value"],
                Value::from(format!("!!(\n{text}\n)")),
                "{yaml}"
            );
        }
    }

    #[test]
    fn only_absent_or_true_filter_is_unfiltered() {
        for yaml in ["true", "'true'", "null"] {
            let (conf, d) = one(yaml);
            assert!(d.items.is_empty(), "{yaml}: {:?}", d.items);
            let f = conf["functions"].as_sequence().unwrap();
            assert_eq!(f.len(), 2, "{yaml}: no guard eval");
            assert_eq!(f[0]["filter"], "true");
        }
    }

    #[test]
    fn non_scalar_placeholder_filter_is_malformed() {
        let (conf, d) = one("[a]");
        assert_eq!(codes(&d), vec![Code::MalformedRef]);
        assert!(conf["functions"].as_sequence().unwrap().is_empty());
    }

    #[test]
    fn spliced_function_scalar_filter_is_kept_false() {
        let mut t = out();
        t.insert(
            pipeline_conf("leaf__normalize"),
            b"functions:\n- {id: eval, filter: false, final: true, conf: {}}\n- {id: eval, filter: 2, conf: {}}\n- {id: eval, conf: {}}\n".to_vec(),
        );
        let p = "functions:\n- {id: \"@include\", filter: B, conf: {from: leaf, pipeline: normalize}}\n";
        let mut conf: Value = serde_yaml_ng::from_str(p).unwrap();
        let mut d = Diagnostics::default();
        splice_includes(&mut conf, "f", "main", &index(), &t, &mut d);
        assert!(d.items.is_empty(), "{:?}", d.items);
        let f = conf["functions"].as_sequence().unwrap();
        let flag = "__e['__crblpacker_inc_main__0']";
        assert_eq!(
            f[1]["filter"],
            Value::from(format!("{flag} && (\nfalse\n)"))
        );
        assert_eq!(f[2]["filter"], Value::from(format!("{flag} && (\n2\n)")));
        assert_eq!(f[3]["filter"], Value::from(format!("{flag} && (\ntrue\n)")));
    }

    #[test]
    fn trailing_line_comment_cannot_swallow_paren() {
        let (conf, _) = one("\"x==1 // note\"");
        let f = conf["functions"].as_sequence().unwrap();
        assert_eq!(f[0]["conf"]["add"][0]["value"], "!!(\nx==1 // note\n)");
    }

    #[test]
    fn missing_vendored_conf_is_reported() {
        let mut conf: Value = serde_yaml_ng::from_str(
            "functions:\n- {id: \"@include\", conf: {from: leaf, pipeline: normalize}}\n",
        )
        .unwrap();
        let mut d = Diagnostics::default();
        splice_includes(&mut conf, "f", "main", &index(), &PackTree::new(), &mut d);
        assert_eq!(codes(&d), vec![Code::UnknownPipeline]);
        assert!(d.items[0].message.contains("conf.yml"));
    }

    #[test]
    fn include_final_is_error() {
        let p = "functions:\n- {id: \"@include\", final: true, conf: {from: leaf, pipeline: normalize}}\n";
        let (conf, changed, d) = run(p);
        assert!(changed);
        assert_eq!(codes(&d), vec![Code::IncludeFinal]);
        assert!(conf["functions"].as_sequence().unwrap().is_empty());
    }

    #[test]
    fn include_missing_from_is_malformed() {
        let p = "functions:\n- {id: \"@include\", conf: {pipeline: normalize}}\n";
        assert_eq!(codes(&run(p).2), vec![Code::MalformedRef]);
    }

    #[test]
    fn include_unknown_pipeline() {
        let p = "functions:\n- {id: \"@include\", conf: {from: leaf, pipeline: nope}}\n";
        let (_, _, d) = run(p);
        assert_eq!(codes(&d), vec![Code::UnknownPipeline]);
        assert!(d.items[0].message.contains("nope"));
    }

    #[test]
    fn include_group_collision() {
        let p = "groups: {leaf__normalize__g1: {name: X}}\nfunctions:\n- {id: \"@include\", conf: {from: leaf, pipeline: normalize}}\n";
        let (conf, _, d) = run(p);
        assert_eq!(codes(&d), vec![Code::Collision]);
        assert!(conf["functions"].as_sequence().unwrap().is_empty());
    }

    #[test]
    fn errors_do_not_stop_other_placeholders() {
        let p = "functions:\n\
            - {id: \"@include\", conf: {from: leaf, pipeline: nope}}\n\
            - {id: \"@include\", conf: {from: leaf, pipeline: normalize}}\n\
            - {id: \"@include\", conf: {from: leaf, pipeline: normalize}}\n";
        let (conf, _, d) = run(p);
        assert_eq!(codes(&d), vec![Code::UnknownPipeline]);
        assert_eq!(conf["functions"].as_sequence().unwrap().len(), 4);
        assert_eq!(conf["groups"].as_mapping().unwrap().len(), 1);
    }
}
