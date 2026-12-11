//! Resolves the parent pack's own `@alias/name` references to vendored names.

use std::collections::{BTreeMap, BTreeSet};

use serde_yaml_ng::Value;

use crate::catalogue::{Kind, STRUCTURED};
use crate::diag::{Code, Diag, Diagnostics};
use crate::include::splice_includes;
use crate::layout::{ROUTES, SEP, pipeline_id_of};
use crate::tree::PackTree;
use crate::vendor::VendoredDep;
use crate::yaml;

pub struct DepIndex {
    deps: BTreeMap<String, VendoredDep>,
}

impl DepIndex {
    pub fn new(deps: Vec<VendoredDep>) -> Self {
        DepIndex {
            deps: deps.into_iter().map(|d| (d.alias.clone(), d)).collect(),
        }
    }

    /// `@a/x` gives `Some(("a","x"))`; anything not starting with `@` gives `None`.
    pub fn parse_ref(s: &str) -> Result<Option<(&str, &str)>, Code> {
        let Some(rest) = s.strip_prefix('@') else {
            return Ok(None);
        };
        match rest.split_once('/') {
            Some((a, n)) if !a.is_empty() && !n.is_empty() => Ok(Some((a, n))),
            _ => Err(Code::MalformedRef),
        }
    }

    pub fn pipeline(&self, alias: &str, id: &str) -> Result<String, Code> {
        let dep = self.deps.get(alias).ok_or(Code::UnknownAlias)?;
        if dep.pipelines.contains(id) {
            Ok(format!("{alias}{SEP}{id}"))
        } else {
            Err(Code::UnknownPipeline)
        }
    }

    pub fn lookup(&self, alias: &str, file: &str) -> Result<String, Code> {
        let dep = self.deps.get(alias).ok_or(Code::UnknownAlias)?;
        if dep.lookups.contains(file) {
            Ok(format!("{alias}{SEP}{file}"))
        } else {
            Err(Code::UnknownLookup)
        }
    }
}

/// Rewrites one reference string in place if it starts with `@`; reports failures.
fn rewrite_ref(s: &mut String, kind: Kind, index: &DepIndex, file: &str, diags: &mut Diagnostics) {
    let result = match DepIndex::parse_ref(s) {
        Ok(None) => return,
        Ok(Some((a, n))) => match kind {
            Kind::Lookup => index.lookup(a, n),
            _ => index.pipeline(a, n),
        },
        Err(c) => Err(c),
    };
    match result {
        Ok(new) => *s = new,
        Err(code) => diags.push(Diag::new(
            code,
            Some(file),
            format!("cannot resolve reference `{s}`"),
        )),
    }
}

fn rewrite_pipeline_refs(conf: &mut Value, index: &DepIndex, file: &str, diags: &mut Diagnostics) {
    let Some(funcs) = conf.get_mut("functions").and_then(Value::as_sequence_mut) else {
        return;
    };
    for f in funcs {
        let id = f.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
        for (fid, path, kind) in STRUCTURED {
            if *fid != id {
                continue;
            }
            let mut cur = Some(&mut *f);
            for seg in *path {
                cur = cur.and_then(|c| c.get_mut(*seg));
            }
            if let Some(Value::String(s)) = cur {
                rewrite_ref(s, *kind, index, file, diags);
            }
        }
    }
}

fn rewrite_route_refs(doc: &mut Value, index: &DepIndex, file: &str, diags: &mut Diagnostics) {
    let Some(routes) = doc.get_mut("routes").and_then(Value::as_sequence_mut) else {
        return;
    };
    for r in routes {
        if let Some(Value::String(s)) = r.get_mut("pipeline") {
            rewrite_ref(s, Kind::Pipeline, index, file, diags);
        }
    }
}

/// For each parent path that is a pipeline conf or the route table: parse, rewrite `@` refs in
/// Chain processor / Lookup file / route `pipeline`, and re-serialise only if the value changed.
pub fn resolve_parent(
    out: &mut PackTree,
    parent_paths: &BTreeSet<String>,
    index: &DepIndex,
    diags: &mut Diagnostics,
) {
    for path in parent_paths {
        let is_route = path == ROUTES;
        let host = pipeline_id_of(path);
        if !is_route && host.is_none() {
            continue;
        }
        let Some(bytes) = out.get(path) else { continue };
        let Some(original) = yaml::parse(bytes, path, diags) else {
            continue;
        };
        let mut doc = original.clone();
        let mut spliced = false;
        if let Some(host) = host {
            spliced = splice_includes(&mut doc, path, host, index, out, diags);
            rewrite_pipeline_refs(&mut doc, index, path, diags);
        } else {
            rewrite_route_refs(&mut doc, index, path, diags);
        }
        if spliced || doc != original {
            out.insert(path.clone(), yaml::to_bytes(&doc));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: &str = "default/pipelines/main/conf.yml";

    fn set<const N: usize>(a: [&str; N]) -> BTreeSet<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn index() -> DepIndex {
        DepIndex::new(vec![VendoredDep {
            alias: "leaf".into(),
            pipelines: set(["normalize", "tag"]),
            lookups: set(["hosts.csv"]),
        }])
    }

    fn run(files: &[(&str, &str)]) -> (PackTree, Diagnostics) {
        let mut t = PackTree::new();
        let mut paths = BTreeSet::new();
        for (p, c) in files {
            t.insert(*p, c.as_bytes().to_vec());
            paths.insert(p.to_string());
        }
        let mut d = Diagnostics::default();
        resolve_parent(&mut t, &paths, &index(), &mut d);
        (t, d)
    }

    fn chain_conf(procs: &[&str]) -> String {
        let mut s = String::from("functions:\n");
        for p in procs {
            s += &format!("- id: chain\n  conf:\n    processor: \"{p}\"\n");
        }
        s
    }

    fn yml(t: &PackTree, p: &str) -> Value {
        serde_yaml_ng::from_slice(t.get(p).unwrap()).unwrap()
    }

    fn codes(d: &Diagnostics) -> Vec<Code> {
        d.items.iter().map(|i| i.code).collect()
    }

    #[test]
    fn rewrites_chain_lookup_and_route() {
        let conf = "functions:\n\
            - {id: chain, conf: {processor: '@leaf/normalize'}}\n\
            - {id: lookup, conf: {file: '@leaf/hosts.csv'}}\n\
            - {id: chain, conf: {processor: local}}\n";
        let route = "id: default\ngroups: {}\ncomments: []\nroutes:\n\
            - {id: a, name: a, final: true, disabled: false, pipeline: '@leaf/tag', description: '', clones: [], enableOutputExpression: false, filter: 'true'}\n\
            - {id: b, name: b, final: true, disabled: false, pipeline: main, description: '', clones: [], enableOutputExpression: false, filter: 'true'}\n";
        let (t, d) = run(&[(MAIN, conf), (ROUTES, route)]);
        assert!(d.items.is_empty(), "{:?}", d.items);
        let c = yml(&t, MAIN);
        let f = c["functions"].as_sequence().unwrap();
        assert_eq!(f[0]["conf"]["processor"], "leaf__normalize");
        assert_eq!(f[1]["conf"]["file"], "leaf__hosts.csv");
        assert_eq!(f[2]["conf"]["processor"], "local");
        let r = yml(&t, ROUTES);
        assert_eq!(r["routes"][0]["pipeline"], "leaf__tag");
        assert_eq!(r["routes"][1]["pipeline"], "main");
    }

    #[test]
    fn untouched_parent_file_is_byte_identical() {
        let keep = "# keep me\nfunctions:   []\n";
        let (t, d) = run(&[("default/pipelines/other/conf.yml", keep)]);
        assert!(d.items.is_empty());
        assert_eq!(
            t.get("default/pipelines/other/conf.yml"),
            Some(keep.as_bytes())
        );
    }

    #[test]
    fn all_errors_listed() {
        let conf = "functions:\n\
            - {id: chain, conf: {processor: '@nope/x'}}\n\
            - {id: chain, conf: {processor: '@leaf/missing'}}\n\
            - {id: lookup, conf: {file: '@leaf/missing.csv'}}\n";
        let (_, d) = run(&[(MAIN, conf)]);
        assert_eq!(
            codes(&d),
            vec![
                Code::UnknownAlias,
                Code::UnknownPipeline,
                Code::UnknownLookup
            ]
        );
        assert!(d.items[0].message.contains("@nope/x"));
    }

    #[test]
    fn malformed_refs_are_errors() {
        let (_, d) = run(&[(MAIN, &chain_conf(&["@leaf", "@/x", "@leaf/"]))]);
        assert_eq!(codes(&d), vec![Code::MalformedRef; 3]);
        assert!(d.items[1].message.contains("@/x"));
    }

    #[test]
    fn resolve_parent_splices() {
        let leaf = "default/pipelines/leaf__normalize/conf.yml";
        let conf = "functions:\n- {id: '@include', conf: {from: leaf, pipeline: normalize}}\n";
        let mut t = PackTree::new();
        t.insert(
            leaf,
            b"functions:\n- {id: eval, conf: {add: []}}\n".to_vec(),
        );
        t.insert(MAIN, conf.as_bytes().to_vec());
        let paths = set([MAIN]);
        let mut d = Diagnostics::default();
        resolve_parent(&mut t, &paths, &index(), &mut d);
        assert!(d.items.is_empty(), "{:?}", d.items);
        let c = yml(&t, MAIN);
        let f = c["functions"].as_sequence().unwrap();
        assert_eq!(f.len(), 1);
        assert_eq!(f[0]["id"], "eval");
        assert!(!String::from_utf8_lossy(t.get(MAIN).unwrap()).contains("@include"));
    }

    #[test]
    fn invalid_parent_yaml_reports_file() {
        let (_, d) = run(&[(MAIN, "functions: [")]);
        assert_eq!(codes(&d), vec![Code::YamlInvalid]);
        assert_eq!(d.items[0].file.as_deref(), Some(MAIN));
    }
}
