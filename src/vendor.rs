//! Copies one dependency pack into the output tree under an `<alias>__` namespace.

use std::collections::{BTreeMap, BTreeSet};

use serde_yaml_ng::{Mapping, Value};

use crate::catalogue::{Renames, rewrite_expr, rewrite_pipeline};
use crate::diag::{Code, Diag, Diagnostics};
use crate::include::FLAG_PREFIX;
use crate::layout::{
    KEYED_YML, LOOKUPS_DIR, NOT_VENDORED, PIPELINES_DIR, PREFIXED_FILE_DIRS, SEP, VARS,
    pipeline_id_of,
};
use crate::tree::PackTree;
use crate::yaml;

const SCHEMAS_YML: &str = "default/schemas.yml";
const SCHEMAS_DIR: &str = "default/schemas/";
const SAMPLES_YML: &str = "default/samples.yml";
const SAMPLES_DIR: &str = "data/samples/";

/// Names are the ORIGINAL (unprefixed) dependency names.
#[derive(Debug, Clone, PartialEq)]
pub struct VendoredDep {
    pub alias: String,
    pub pipelines: BTreeSet<String>,
    pub lookups: BTreeSet<String>,
}

/// `key` is set for a keyed-YAML entry; otherwise the whole `file` collided.
fn collision(diags: &mut Diagnostics, file: &str, key: Option<&str>) {
    let what = key.map_or_else(String::new, |k| format!("key `{k}` "));
    diags.push(Diag::new(
        Code::Collision,
        Some(file),
        format!("{what}already exists in the output; dependency asset skipped"),
    ));
}

/// Inserts without ever overwriting; reports a Collision instead.
fn put(out: &mut PackTree, path: String, bytes: Vec<u8>, diags: &mut Diagnostics) {
    if out.contains(&path) {
        collision(diags, &path, None);
    } else {
        out.insert(path, bytes);
    }
}

/// Rewrites every string equal to a key of `map` (recursively).
fn rewrite_exact(v: &mut Value, map: &BTreeMap<String, String>) {
    match v {
        Value::String(s) => {
            if let Some(n) = map.get(s.as_str()) {
                *s = n.clone();
            }
        }
        Value::Sequence(q) => q.iter_mut().for_each(|i| rewrite_exact(i, map)),
        Value::Mapping(m) => m.values_mut().for_each(|i| rewrite_exact(i, map)),
        _ => {}
    }
}

/// Namespaces `@include` flags from the dep's own splicing: `__crblpacker_inc_<host>__<n>`
/// becomes `__crblpacker_inc_<alias>__<host>__<n>`, matching the vendored pipeline id.
fn namespace_flags(v: &mut Value, to: &str) {
    match v {
        Value::String(s) if s.contains(FLAG_PREFIX) => *s = s.replace(FLAG_PREFIX, to),
        Value::Sequence(q) => q.iter_mut().for_each(|i| namespace_flags(i, to)),
        Value::Mapping(m) => m.values_mut().for_each(|i| namespace_flags(i, to)),
        _ => {}
    }
}

/// Inserts the dep's assets into `out` under `<alias>__`. Never overwrites: an existing path or
/// keyed-YAML key is a Collision error and that asset is skipped. NOT_VENDORED files are skipped
/// silently; any other file outside PIPELINES_DIR / PREFIXED_FILE_DIRS / KEYED_YML is an
/// UnknownDepFile warning.
pub fn vendor(
    dep: &PackTree,
    alias: &str,
    out: &mut PackTree,
    diags: &mut Diagnostics,
) -> VendoredDep {
    let pre = |n: &str| format!("{alias}{SEP}{n}");
    let mut pipelines: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut prefixed: Vec<(&str, &str)> = Vec::new(); // (dir, path)
    let mut keyed: Vec<&str> = Vec::new();
    for path in dep.paths() {
        if NOT_VENDORED.contains(&path) {
            continue;
        }
        if let Some(rest) = path.strip_prefix(PIPELINES_DIR) {
            if let Some((id, _)) = rest.split_once('/') {
                pipelines.entry(id.to_owned()).or_default().push(path);
                continue;
            }
        } else if let Some(dir) = PREFIXED_FILE_DIRS.iter().find(|d| path.starts_with(**d)) {
            prefixed.push((dir, path));
            continue;
        } else if KEYED_YML.contains(&path) {
            keyed.push(path);
            continue;
        }
        diags.push(Diag::new(
            Code::UnknownDepFile,
            Some(path),
            "file is not part of any known vendored asset kind and was not copied",
        ));
    }

    let mut keyed_maps: BTreeMap<&str, Mapping> = BTreeMap::new();
    for path in keyed {
        let bytes = dep.get(path).expect("listed path exists");
        match yaml::parse(bytes, path, diags) {
            Some(Value::Mapping(m)) => {
                keyed_maps.insert(path, m);
            }
            Some(Value::Null) => {}
            Some(_) => diags.push(Diag::new(
                Code::YamlInvalid,
                Some(path),
                "expected a mapping",
            )),
            None => {}
        }
    }
    let key_names = |p: &str| -> Vec<String> {
        keyed_maps.get(p).map_or_else(Vec::new, |m| {
            m.keys()
                .filter_map(|k| k.as_str().map(str::to_owned))
                .collect()
        })
    };

    // 1. Renames.
    let mut r = Renames::default();
    let mut lookups = BTreeSet::new();
    let mut file_renames: BTreeMap<&str, BTreeMap<String, String>> = BTreeMap::new();
    for id in pipelines.keys() {
        r.pipelines.insert(id.clone(), pre(id));
    }
    for (dir, path) in &prefixed {
        let name = &path[dir.len()..];
        file_renames
            .entry(dir)
            .or_default()
            .insert(name.to_owned(), pre(name));
        if *dir == LOOKUPS_DIR && !name.ends_with(".yml") {
            lookups.insert(name.to_owned());
            r.lookups.insert(name.to_owned(), pre(name));
        }
    }
    for k in key_names(VARS) {
        r.vars.insert(k.clone(), pre(&k));
    }
    for k in key_names(SCHEMAS_YML) {
        r.schemas.insert(k.clone(), pre(&k));
    }

    // 2. Pipelines.
    for (id, files) in &pipelines {
        let new_dir = format!("{PIPELINES_DIR}{}/", pre(id));
        let mut planned: Vec<(String, Vec<u8>)> = Vec::new();
        for path in files {
            let rest = &path[PIPELINES_DIR.len() + id.len() + 1..];
            let bytes = dep.get(path).expect("listed path exists");
            let bytes = if pipeline_id_of(path).is_some() {
                let Some(mut conf) = yaml::parse(bytes, path, diags) else {
                    continue;
                };
                rewrite_pipeline(&mut conf, &r, path, diags);
                namespace_flags(&mut conf, &format!("{FLAG_PREFIX}{alias}{SEP}"));
                yaml::to_bytes(&conf)
            } else {
                bytes.to_vec()
            };
            planned.push((format!("{new_dir}{rest}"), bytes));
        }
        let clashes: Vec<&String> = planned
            .iter()
            .map(|p| &p.0)
            .filter(|p| out.contains(p))
            .collect();
        if clashes.is_empty() {
            for (p, b) in planned {
                out.insert(p, b);
            }
        } else {
            clashes.into_iter().for_each(|p| collision(diags, p, None));
        }
    }

    // 3. Prefixed files; lookup metadata is renamed and its id rewritten.
    for (dir, path) in &prefixed {
        let name = &path[dir.len()..];
        let bytes = dep.get(path).expect("listed path exists");
        let mut bytes = bytes.to_vec();
        if *dir == LOOKUPS_DIR && name.ends_with(".yml") {
            let Some(mut meta) = yaml::parse(&bytes, path, diags) else {
                continue;
            };
            if let Some(Value::String(id)) = meta.get_mut("id") {
                *id = r
                    .lookups
                    .get(id.as_str())
                    .cloned()
                    .unwrap_or_else(|| pre(id));
            }
            bytes = yaml::to_bytes(&meta);
        }
        put(out, format!("{dir}{}", pre(name)), bytes, diags);
    }

    // 4. Keyed YAML merges.
    let stems = |dir: &str| -> BTreeMap<String, String> {
        let mut m = BTreeMap::new();
        for (n, new) in file_renames.get(dir).into_iter().flatten() {
            m.insert(n.clone(), new.clone());
            if let Some(stem) = n.strip_suffix(".json") {
                m.insert(stem.to_owned(), pre(stem));
            }
        }
        m
    };
    let schema_names = stems(SCHEMAS_DIR);
    let sample_names = file_renames.get(SAMPLES_DIR).cloned().unwrap_or_default();
    for (path, map) in keyed_maps {
        let mut parent = match out.get(path) {
            None => Mapping::new(),
            Some(b) => match yaml::parse(b, path, diags) {
                Some(Value::Mapping(m)) => m,
                Some(Value::Null) => Mapping::new(),
                Some(_) => {
                    diags.push(Diag::new(
                        Code::YamlInvalid,
                        Some(path),
                        "expected a mapping",
                    ));
                    continue;
                }
                None => continue, // parse error already reported; never clobber the parent
            },
        };
        let mut added = false;
        for (k, mut v) in map {
            let Some(key) = k.as_str().map(pre) else {
                continue;
            };
            if parent.contains_key(key.as_str()) {
                collision(diags, path, Some(&key));
                continue;
            }
            match path {
                SCHEMAS_YML => rewrite_exact(&mut v, &schema_names),
                SAMPLES_YML => rewrite_exact(&mut v, &sample_names),
                VARS => {
                    if let Some(Value::String(s)) = v.get_mut("value") {
                        *s = rewrite_expr(s, &r);
                    }
                }
                _ => {}
            }
            parent.insert(Value::String(key), v);
            added = true;
        }
        if added {
            out.insert(path.to_owned(), yaml::to_bytes(&Value::Mapping(parent)));
        }
    }

    VendoredDep {
        alias: alias.to_owned(),
        pipelines: pipelines.into_keys().collect(),
        lookups,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set<const N: usize>(a: [&str; N]) -> BTreeSet<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn dep() -> PackTree {
        let mut t = PackTree::new();
        let mut put = |p: &str, c: &str| {
            t.insert(p, c.as_bytes().to_vec());
        };
        put("package.json", "{}");
        put("README.md", "hi");
        put("default/pack.yml", "x: 1\n");
        put("default/pipelines/route.yml", "id: default\nroutes: []\n");
        put(
            "default/pipelines/normalize/conf.yml",
            "functions:\n- {id: chain, conf: {processor: tag}}\n- {id: lookup, conf: {file: hosts.csv}}\n",
        );
        put(
            "default/pipelines/tag/conf.yml",
            "functions:\n- {id: eval, conf: {add: [{name: t, value: C.vars.env_tag}]}}\n",
        );
        put("data/lookups/hosts.csv", "h,o\n");
        put(
            "data/lookups/hosts.yml",
            "id: hosts.csv\nversion: aAbA2vlu\nsize: 4\n",
        );
        put(
            "default/vars.yml",
            "env_tag:\n  type: string\n  value: \"'prod'\"\n  description: environment tag\n",
        );
        put("default/parsers.yml", "p1: {type: csv}\n");
        put("default/weird.yml", "a: 1\n");
        t
    }

    fn parent() -> PackTree {
        let mut o = PackTree::new();
        o.insert(
            "default/vars.yml",
            b"parent_var:\n  type: string\n  value: \"'x'\"\n".to_vec(),
        );
        o
    }

    fn keys(t: &PackTree, p: &str) -> Vec<String> {
        let v: Value = serde_yaml_ng::from_slice(t.get(p).unwrap()).unwrap();
        v.as_mapping()
            .unwrap()
            .keys()
            .map(|k| k.as_str().unwrap().to_owned())
            .collect()
    }

    fn yml(t: &PackTree, p: &str) -> Value {
        serde_yaml_ng::from_slice(t.get(p).unwrap()).unwrap()
    }

    #[test]
    fn vendors_under_prefix() {
        let mut out = parent();
        let mut d = Diagnostics::default();
        let v = vendor(&dep(), "leaf", &mut out, &mut d);
        assert!(out.contains("default/pipelines/leaf__normalize/conf.yml"));
        assert!(out.contains("default/pipelines/leaf__tag/conf.yml"));
        assert!(out.contains("data/lookups/leaf__hosts.csv"));
        for p in [
            "package.json",
            "README.md",
            "default/pack.yml",
            "default/pipelines/route.yml",
        ] {
            assert!(!out.contains(p));
        }
        let n = yml(&out, "default/pipelines/leaf__normalize/conf.yml");
        assert_eq!(n["functions"][0]["conf"]["processor"], "leaf__tag");
        assert_eq!(n["functions"][1]["conf"]["file"], "leaf__hosts.csv");
        let t = yml(&out, "default/pipelines/leaf__tag/conf.yml");
        assert_eq!(
            t["functions"][0]["conf"]["add"][0]["value"],
            "C.vars.leaf__env_tag"
        );
        assert_eq!(
            keys(&out, "default/vars.yml"),
            ["parent_var", "leaf__env_tag"]
        );
        assert_eq!(keys(&out, "default/parsers.yml"), ["leaf__p1"]);
        assert_eq!(
            v,
            VendoredDep {
                alias: "leaf".into(),
                pipelines: set(["normalize", "tag"]),
                lookups: set(["hosts.csv"])
            }
        );
        assert_eq!(d.items.len(), 1);
        assert_eq!(d.items[0].code, Code::UnknownDepFile);
        assert_eq!(d.items[0].file.as_deref(), Some("default/weird.yml"));
    }

    #[test]
    fn include_flags_are_namespaced_by_alias() {
        let mut dep = PackTree::new();
        dep.insert(
            "default/pipelines/a/conf.yml",
            b"functions:\n\
            - {id: eval, filter: 'true', conf: {add: [{name: __crblpacker_inc_a__0, value: '!!(x)'}]}}\n\
            - {id: eval, filter: \"__e['__crblpacker_inc_a__0'] && (y)\", conf: {add: [{name: k, value: __crblpacker_inc_a__0}], nested: {deep: [__crblpacker_inc_a__0]}}}\n"
                .to_vec(),
        );
        let mut out = PackTree::new();
        let mut d = Diagnostics::default();
        vendor(&dep, "mid", &mut out, &mut d);
        assert!(d.items.is_empty(), "{:?}", d.items);
        let text = String::from_utf8(
            out.get("default/pipelines/mid__a/conf.yml")
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(!text.contains("__crblpacker_inc_a__"), "{text}");
        let c = yml(&out, "default/pipelines/mid__a/conf.yml");
        let nm = "__crblpacker_inc_mid__a__0";
        assert_eq!(c["functions"][0]["conf"]["add"][0]["name"], nm);
        assert_eq!(
            c["functions"][1]["filter"],
            Value::from(format!("__e['{nm}'] && (y)"))
        );
        assert_eq!(c["functions"][1]["conf"]["add"][0]["value"], nm);
        assert_eq!(c["functions"][1]["conf"]["nested"]["deep"][0], nm);
    }

    #[test]
    fn lookup_metadata_is_renamed_and_id_rewritten() {
        let mut out = PackTree::new();
        let mut d = Diagnostics::default();
        vendor(&dep(), "leaf", &mut out, &mut d);
        assert!(!out.contains("data/lookups/hosts.yml"));
        let m = yml(&out, "data/lookups/leaf__hosts.yml");
        assert_eq!(m["id"], "leaf__hosts.csv");
        assert_eq!(m["version"], "aAbA2vlu");
        assert_eq!(m["size"], 4);
    }

    #[test]
    fn schemas_and_samples_are_prefixed_consistently() {
        let mut dep = PackTree::new();
        dep.insert(
            "default/schemas.yml",
            b"s1:\n  file: s1.json\n  name: s1\n".to_vec(),
        );
        dep.insert("default/schemas/s1.json", b"{}".to_vec());
        dep.insert(
            "default/samples.yml",
            b"m1:\n  sampleName: m1.json\n  size: 3\n".to_vec(),
        );
        dep.insert("data/samples/m1.json", b"[]".to_vec());
        dep.insert("default/pipelines/p/extra.txt", b"x".to_vec());
        let mut out = PackTree::new();
        let mut d = Diagnostics::default();
        vendor(&dep, "leaf", &mut out, &mut d);
        assert!(d.items.is_empty());
        assert!(out.contains("default/schemas/leaf__s1.json"));
        assert!(out.contains("data/samples/leaf__m1.json"));
        assert_eq!(
            out.get("default/pipelines/leaf__p/extra.txt"),
            Some(&b"x"[..])
        );
        let s = yml(&out, "default/schemas.yml");
        assert_eq!(s["leaf__s1"]["file"], "leaf__s1.json");
        assert_eq!(s["leaf__s1"]["name"], "leaf__s1");
        let m = yml(&out, "default/samples.yml");
        assert_eq!(m["leaf__m1"]["sampleName"], "leaf__m1.json");
    }

    #[test]
    fn pipeline_collision_is_error_and_parent_kept() {
        let mut out = parent();
        out.insert("default/pipelines/leaf__tag/conf.yml", b"PARENT".to_vec());
        let mut d = Diagnostics::default();
        vendor(&dep(), "leaf", &mut out, &mut d);
        assert!(d.items.iter().any(|i| i.code == Code::Collision));
        assert_eq!(
            out.get("default/pipelines/leaf__tag/conf.yml"),
            Some(&b"PARENT"[..])
        );
    }

    #[test]
    fn collision_messages_do_not_repeat_the_file() {
        let mut out = PackTree::new();
        out.insert("default/pipelines/leaf__tag/conf.yml", b"P".to_vec());
        out.insert(
            "default/vars.yml",
            b"leaf__env_tag:\n  type: string\n  value: \"'mine'\"\n".to_vec(),
        );
        let mut d = Diagnostics::default();
        vendor(&dep(), "leaf", &mut out, &mut d);
        let lines: Vec<String> = d
            .items
            .iter()
            .filter(|i| i.code == Code::Collision)
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            lines,
            [
                "error[collision] default/pipelines/leaf__tag/conf.yml: already exists in the output; dependency asset skipped",
                "error[collision] default/vars.yml: key `leaf__env_tag` already exists in the output; dependency asset skipped",
            ]
        );
    }

    #[test]
    fn var_collision_is_error() {
        let mut out = PackTree::new();
        out.insert(
            "default/vars.yml",
            b"leaf__env_tag:\n  type: string\n  value: \"'mine'\"\n".to_vec(),
        );
        let mut d = Diagnostics::default();
        vendor(&dep(), "leaf", &mut out, &mut d);
        assert!(d.items.iter().any(|i| i.code == Code::Collision));
        let v = yml(&out, "default/vars.yml");
        assert_eq!(v["leaf__env_tag"]["value"], "'mine'");
    }

    #[test]
    fn invalid_dep_yaml_reports_file() {
        let mut dep = dep();
        dep.insert("default/pipelines/tag/conf.yml", b"functions: [".to_vec());
        let mut out = PackTree::new();
        let mut d = Diagnostics::default();
        vendor(&dep, "leaf", &mut out, &mut d);
        let e = d
            .items
            .iter()
            .find(|i| i.code == Code::YamlInvalid)
            .unwrap();
        assert_eq!(e.file.as_deref(), Some("default/pipelines/tag/conf.yml"));
    }

    fn count(d: &Diagnostics, c: Code) -> usize {
        d.items.iter().filter(|i| i.code == c).count()
    }

    #[test]
    fn prefixed_file_collisions_keep_parent() {
        let mut out = PackTree::new();
        for p in [
            "data/lookups/leaf__hosts.csv",
            "data/lookups/leaf__hosts.yml",
            "default/schemas/leaf__s1.json",
        ] {
            out.insert(p, b"PARENT".to_vec());
        }
        let mut dep = dep();
        dep.insert("default/schemas/s1.json", b"{}".to_vec());
        let mut d = Diagnostics::default();
        vendor(&dep, "leaf", &mut out, &mut d);
        assert_eq!(count(&d, Code::Collision), 3);
        for p in [
            "data/lookups/leaf__hosts.csv",
            "data/lookups/leaf__hosts.yml",
            "default/schemas/leaf__s1.json",
        ] {
            assert_eq!(out.get(p), Some(&b"PARENT"[..]));
        }
    }

    #[test]
    fn schema_key_collision_is_error() {
        let mut dep = PackTree::new();
        dep.insert("default/schemas.yml", b"s1: {a: 1}\ns2: {a: 2}\n".to_vec());
        let mut out = PackTree::new();
        out.insert("default/schemas.yml", b"leaf__s1: {a: 9}\n".to_vec());
        let mut d = Diagnostics::default();
        vendor(&dep, "leaf", &mut out, &mut d);
        assert_eq!(count(&d, Code::Collision), 1);
        let s = yml(&out, "default/schemas.yml");
        assert_eq!(s["leaf__s1"]["a"], 9);
        assert_eq!(s["leaf__s2"]["a"], 2);
    }

    #[test]
    fn unusable_parent_keyed_file_is_diagnosed_and_kept() {
        for (bad, n_invalid) in [(&b"- a\n- b\n"[..], 1), (&b"a: ["[..], 1)] {
            let mut out = PackTree::new();
            out.insert("default/vars.yml", bad.to_vec());
            let mut d = Diagnostics::default();
            vendor(&dep(), "leaf", &mut out, &mut d);
            assert_eq!(count(&d, Code::YamlInvalid), n_invalid);
            let e = d
                .items
                .iter()
                .find(|i| i.code == Code::YamlInvalid)
                .unwrap();
            assert_eq!(e.file.as_deref(), Some("default/vars.yml"));
            assert_eq!(out.get("default/vars.yml"), Some(bad));
        }
    }
}
