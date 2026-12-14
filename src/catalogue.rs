//! The single table of known reference sites in pipeline configs, and the rewriter.

use crate::diag::{Code, Diag, Diagnostics};
use regex::Regex;
use serde_yaml_ng::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pipeline,
    Lookup,
    Var,
    Schema,
}

/// Old name to new name, per kind.
#[derive(Debug, Default, Clone)]
pub struct Renames {
    pub pipelines: BTreeMap<String, String>,
    pub lookups: BTreeMap<String, String>,
    pub vars: BTreeMap<String, String>,
    pub schemas: BTreeMap<String, String>,
}

impl Renames {
    pub fn get(&self, k: Kind) -> &BTreeMap<String, String> {
        match k {
            Kind::Pipeline => &self.pipelines,
            Kind::Lookup => &self.lookups,
            Kind::Var => &self.vars,
            Kind::Schema => &self.schemas,
        }
    }
}

/// Function id, path inside the function object, kind. The single table to extend.
pub const STRUCTURED: &[(&str, &[&str], Kind)] = &[
    ("chain", &["conf", "processor"], Kind::Pipeline),
    ("lookup", &["conf", "file"], Kind::Lookup),
];

/// Regex with named group `name`, and kind. The single table to extend.
pub const EXPR: &[(&str, Kind)] = &[
    (r#"C\.Lookup\(\s*['"](?P<name>[^'"]+)['"]"#, Kind::Lookup),
    (r#"C\.vars\.(?P<name>[A-Za-z_$][\w$]*)"#, Kind::Var),
    (r#"C\.vars\[\s*['"](?P<name>[^'"]+)['"]\s*\]"#, Kind::Var),
    (r#"C\.Schema\(\s*['"](?P<name>[^'"]+)['"]"#, Kind::Schema),
];

static EXPR_RE: LazyLock<Vec<(Regex, Kind)>> = LazyLock::new(|| {
    EXPR.iter()
        .map(|(p, k)| (Regex::new(p).expect("valid catalogue regex"), *k))
        .collect()
});

pub fn rewrite_expr(expr: &str, r: &Renames) -> String {
    let mut out = expr.to_owned();
    for (re, kind) in EXPR_RE.iter() {
        let map = r.get(*kind);
        let mut res = String::with_capacity(out.len());
        let mut last = 0;
        for caps in re.captures_iter(&out) {
            let m = caps.name("name").expect("catalogue regex has `name` group");
            if let Some(new) = map.get(m.as_str()) {
                let dotted = *kind == Kind::Var && out[..m.start()].ends_with('.');
                if dotted && !is_identifier(new) {
                    // `C.vars.a-b__x` would parse as a subtraction: use `C.vars['a-b__x']`.
                    res.push_str(&out[last..m.start() - 1]);
                    res.push_str(&format!("['{new}']"));
                } else {
                    res.push_str(&out[last..m.start()]);
                    res.push_str(new);
                }
                last = m.end();
            }
        }
        res.push_str(&out[last..]);
        out = res;
    }
    out
}

/// Is `s` a JavaScript identifier (so `C.vars.<s>` parses)?
pub(crate) fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '_' | '$'))
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$'))
}

/// A character that can be part of a name: an occurrence next to one is part of a longer name.
fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')
}

/// Rewrites names in documentation text (a `description`, a `comment` function). Expressions
/// first, then each old name that stands alone. Names made of only letters and digits are
/// skipped: in prose they are usually words (a pipeline called `tag`), not references.
fn rewrite_prose(text: &str, r: &Renames) -> String {
    let mut out = rewrite_expr(text, r);
    for map in [&r.lookups, &r.vars, &r.pipelines, &r.schemas] {
        for (old, new) in map {
            if old.chars().all(|c| c.is_ascii_alphanumeric()) {
                continue;
            }
            let mut res = String::with_capacity(out.len());
            let mut last = 0;
            for (i, _) in out.match_indices(old.as_str()) {
                let end = i + old.len();
                let before_ok = !out[..i].chars().next_back().is_some_and(name_char);
                let mut after = out[end..].chars();
                let after_ok = match after.next() {
                    None => true,
                    // A full stop ends a sentence unless a name continues after it.
                    Some('.') => !after.next().is_some_and(|c| c.is_ascii_alphanumeric()),
                    Some(c) => !name_char(c),
                };
                if i >= last && before_ok && after_ok {
                    res.push_str(&out[last..i]);
                    res.push_str(new);
                    last = end;
                }
            }
            res.push_str(&out[last..]);
            out = res;
        }
    }
    out
}

fn rewrite_strings(v: &mut Value, path: &mut Vec<String>, skip: &[Vec<&str>], r: &Renames) {
    match v {
        Value::String(s) => {
            if !skip.iter().any(|p| p.iter().eq(path.iter())) {
                *s = rewrite_expr(s, r);
            }
        }
        Value::Sequence(seq) => {
            for item in seq {
                path.push("[]".into());
                rewrite_strings(item, path, skip, r);
                path.pop();
            }
        }
        Value::Mapping(m) => {
            for (k, item) in m.iter_mut() {
                path.push(k.as_str().unwrap_or("").to_owned());
                rewrite_strings(item, path, skip, r);
                path.pop();
            }
        }
        _ => {}
    }
}

fn collect_strings<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
    match v {
        Value::String(s) => out.push(s),
        Value::Sequence(seq) => seq.iter().for_each(|i| collect_strings(i, out)),
        Value::Mapping(m) => m.values().for_each(|i| collect_strings(i, out)),
        _ => {}
    }
}

/// Rewrites one pipeline conf in place: STRUCTURED fields exactly; every other string under
/// `functions[*].filter` and `functions[*].conf` via `rewrite_expr`; names in `description` and in a
/// `comment` function via `rewrite_prose`.
/// Then warns for any remaining occurrence of an old lookup filename that is not part of a
/// longer name (such as its new, prefixed name).
pub fn rewrite_pipeline(conf: &mut Value, r: &Renames, file: &str, diags: &mut Diagnostics) {
    let Some(funcs) = conf.get_mut("functions").and_then(Value::as_sequence_mut) else {
        return;
    };
    for f in funcs.iter_mut() {
        let id = f.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
        // Paths (relative to `conf`) of structured fields: exact names, never expressions.
        let mut skip: Vec<Vec<&str>> = Vec::new();
        for (fid, path, kind) in STRUCTURED {
            if *fid != id {
                continue;
            }
            let mut cur = Some(&mut *f);
            for seg in *path {
                cur = cur.and_then(|c| c.get_mut(*seg));
            }
            if let Some(Value::String(s)) = cur {
                if let Some(new) = r.get(*kind).get(s.as_str()) {
                    *s = new.clone();
                }
                skip.push(path[1..].to_vec());
            }
        }
        if let Some(filter) = f.get_mut("filter") {
            rewrite_strings(filter, &mut Vec::new(), &[], r);
        }
        if let Some(c) = f.get_mut("conf") {
            rewrite_strings(c, &mut Vec::new(), &skip, r);
        }
        if let Some(Value::String(d)) = f.get_mut("description") {
            *d = rewrite_prose(d, r);
        }
        if id == "comment"
            && let Some(Value::String(c)) = f.get_mut("conf").and_then(|c| c.get_mut("comment"))
        {
            *c = rewrite_prose(c, r);
        }
    }

    let mut strings: Vec<&str> = Vec::new();
    for f in funcs.iter() {
        for key in ["filter", "conf"] {
            if let Some(v) = f.get(key) {
                collect_strings(v, &mut strings);
            }
        }
    }
    // An occurrence counts only at the start of a name: not preceded by a name character. This
    // also skips the tail of the rewritten name (`leaf__hosts.csv`).
    let mut warned = BTreeSet::new();
    for old in r.lookups.keys() {
        let stray = strings.iter().any(|s| {
            s.match_indices(old.as_str())
                .any(|(i, _)| !s[..i].chars().next_back().is_some_and(name_char))
        });
        if stray && warned.insert(old.clone()) {
            diags.push(Diag::new(
                Code::UnrewrittenName,
                Some(file),
                format!("lookup name `{old}` appears in a string that was not rewritten"),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn renames() -> Renames {
        let m = |a: &str, b: &str| BTreeMap::from([(a.to_owned(), b.to_owned())]);
        Renames {
            pipelines: m("tag", "leaf__tag"),
            lookups: m("hosts.csv", "leaf__hosts.csv"),
            vars: m("env_tag", "leaf__env_tag"),
            schemas: m("s1", "leaf__s1"),
        }
    }

    fn conf(y: &str) -> Value {
        serde_yaml_ng::from_str(y).unwrap()
    }

    #[test]
    fn rewrites_expressions() {
        assert_eq!(
            rewrite_expr(
                r#"C.Lookup('hosts.csv','hostname') && C.vars.env_tag && C.vars['env_tag'] && C.Schema("s1")"#,
                &renames()
            ),
            r#"C.Lookup('leaf__hosts.csv','hostname') && C.vars.leaf__env_tag && C.vars['leaf__env_tag'] && C.Schema("leaf__s1")"#
        );
    }

    #[test]
    fn var_prefix_is_not_rewritten() {
        let s = "C.vars.env_tag_other";
        assert_eq!(rewrite_expr(s, &renames()), s);
    }

    #[test]
    fn unknown_names_unchanged() {
        let s = "C.Lookup('other.csv')";
        assert_eq!(rewrite_expr(s, &renames()), s);
    }

    #[test]
    fn rewrites_chain_and_lookup_fields() {
        let mut c = conf(
            "functions:\n- {id: chain, conf: {processor: tag}}\n- {id: lookup, conf: {file: hosts.csv}}\n- {id: chain, conf: {processor: other}}\n",
        );
        let mut d = Diagnostics::default();
        rewrite_pipeline(&mut c, &renames(), "f.yml", &mut d);
        let f = c["functions"].as_sequence().unwrap();
        assert_eq!(f[0]["conf"]["processor"], "leaf__tag");
        assert_eq!(f[1]["conf"]["file"], "leaf__hosts.csv");
        assert_eq!(f[2]["conf"]["processor"], "other");
        assert!(d.items.is_empty());
    }

    #[test]
    fn rewrites_filter_and_nested_conf_strings() {
        let mut c = conf(
            "functions:\n- id: eval\n  filter: \"C.vars.env_tag=='x'\"\n  conf:\n    add:\n    - {name: a, value: \"C.vars.env_tag\"}\n",
        );
        let mut d = Diagnostics::default();
        rewrite_pipeline(&mut c, &renames(), "f.yml", &mut d);
        let f = &c["functions"][0];
        assert_eq!(f["filter"], "C.vars.leaf__env_tag=='x'");
        assert_eq!(f["conf"]["add"][0]["value"], "C.vars.leaf__env_tag");
    }

    #[test]
    fn warns_on_unrewritten_lookup_name() {
        let mut c = conf(
            "functions:\n- id: eval\n  conf:\n    add:\n    - {name: n, value: \"'hosts.csv'\"}\n",
        );
        let mut d = Diagnostics::default();
        rewrite_pipeline(&mut c, &renames(), "f.yml", &mut d);
        assert_eq!(c["functions"][0]["conf"]["add"][0]["value"], "'hosts.csv'");
        assert_eq!(d.items.len(), 1);
        assert_eq!(d.items[0].code, Code::UnrewrittenName);
        assert_eq!(d.items[0].file.as_deref(), Some("f.yml"));
        assert!(d.items[0].message.contains("hosts.csv"));
    }

    #[test]
    fn lookup_name_inside_another_name_is_not_stray() {
        let mut r = renames();
        r.lookups
            .insert("bad_hosts.csv".into(), "leaf__bad_hosts.csv".into());
        let mut c = conf(
            "functions:\n- {id: lookup, conf: {file: bad_hosts.csv}}\n- id: eval\n  conf:\n    add:\n    - {name: n, value: \"C.Lookup('my-hosts.csv') || C.Lookup('x.hosts.csv')\"}\n",
        );
        let mut d = Diagnostics::default();
        rewrite_pipeline(&mut c, &r, "f.yml", &mut d);
        assert_eq!(c["functions"][0]["conf"]["file"], "leaf__bad_hosts.csv");
        assert!(d.items.is_empty(), "{:?}", d.items);
    }

    #[test]
    fn stray_lookup_name_after_separator_still_warns() {
        for v in [
            "hosts.csv",
            "'see hosts.csv'",
            "/tmp/hosts.csv",
            "x=hosts.csv",
        ] {
            let y = format!(
                "functions:\n- id: eval\n  conf:\n    add:\n    - {{name: n, value: \"{v}\"}}\n"
            );
            let mut c = conf(&y);
            let mut d = Diagnostics::default();
            rewrite_pipeline(&mut c, &renames(), "f.yml", &mut d);
            assert_eq!(d.items.len(), 1, "{v}");
        }
    }

    #[test]
    fn dotted_var_becomes_bracketed_when_new_name_is_not_an_identifier() {
        let mut r = renames();
        r.vars = BTreeMap::from([("env_tag".into(), "my-dep__env_tag".into())]);
        assert_eq!(
            rewrite_expr("C.vars.env_tag === 'drop' && C.vars['env_tag']", &r),
            "C.vars['my-dep__env_tag'] === 'drop' && C.vars['my-dep__env_tag']"
        );
    }

    #[test]
    fn description_names_are_rewritten() {
        let y = "functions:\n- id: eval\n  description: uses hosts.csv, env_tag and C.vars.env_tag\n  conf: {}\n";
        let mut c = conf(y);
        let mut d = Diagnostics::default();
        rewrite_pipeline(&mut c, &renames(), "f.yml", &mut d);
        assert_eq!(
            c["functions"][0]["description"],
            "uses leaf__hosts.csv, leaf__env_tag and C.vars.leaf__env_tag"
        );
        assert!(d.items.is_empty());
    }

    #[test]
    fn comment_names_are_rewritten_without_warning() {
        let y = "functions:\n- id: comment\n  conf:\n    comment: |-\n      Reads hosts.csv (owned by you).\n      Variables: env_tag.\n";
        let mut c = conf(y);
        let mut d = Diagnostics::default();
        rewrite_pipeline(&mut c, &renames(), "f.yml", &mut d);
        assert_eq!(
            c["functions"][0]["conf"]["comment"],
            "Reads leaf__hosts.csv (owned by you).\nVariables: leaf__env_tag."
        );
        assert!(d.items.is_empty(), "{:?}", d.items);
    }

    #[test]
    fn prose_leaves_plain_words_and_longer_names_alone() {
        // `tag` is a pipeline name but also an English word; `hosts.csv_old` is a longer name.
        let y = "functions:\n- id: comment\n  conf:\n    comment: tag each event; see hosts.csv_old and my_env_tag\n";
        let mut c = conf(y);
        let before = c.clone();
        let mut d = Diagnostics::default();
        rewrite_pipeline(&mut c, &renames(), "f.yml", &mut d);
        assert_eq!(c, before);
    }
}
