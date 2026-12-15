//! Checks a built pack against Cribl's own pipeline and route schemas.
//!
//! `schema/cribl.json` is extracted from Cribl's OpenAPI spec by
//! `examples/extract_cribl_schema.rs` (docs/cribl-format-notes.md section 0). These are the
//! schemas of the REST API objects, which have the same shape as the pack files, so a mismatch is
//! a warning: Cribl's importer may still accept the file.
//!
//! The validator covers the keywords the extracted schemas use: `$ref`, `type`, `properties`,
//! `required`, `additionalProperties`, `items`, `enum`, `allOf`, `anyOf`, `oneOf`, `minimum`,
//! `maximum`, `minLength`, `maxLength`, `minItems` and `pattern`. Other keywords are ignored.
//! `oneOf` is treated as "at least one", so overlapping branches never cause a false warning.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, OnceLock};

use regex::Regex;
use serde_json::{Map, Value};

use crate::diag::{Code, Diag, Diagnostics};
use crate::layout::{ROUTES, pipeline_id_of};
use crate::tree::PackTree;

const SCHEMA_JSON: &str = include_str!("../schema/cribl.json");
const FUNCTIONS_DIR: &str = "default/functions/";
/// The key that names a function in a pipeline's `functions` list.
const FUNCTION_ID: &str = "id";
const MAX_ENUM_SHOWN: usize = 8;
/// The keywords the validator applies. `examples/extract_cribl_schema.rs` refuses a spec whose
/// extracted schemas use any other keyword, so re-extracting cannot quietly weaken the check.
pub const KEYWORDS: &[&str] = &[
    "$ref",
    "type",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "enum",
    "allOf",
    "anyOf",
    "oneOf",
    "minimum",
    "maximum",
    "minLength",
    "maxLength",
    "minItems",
    "pattern",
];
type PatternFn = fn(&str) -> bool;
/// ECMAScript patterns the `regex` crate cannot compile (it has no lookahead), as code.
/// `.` does not match a line break, as in ECMAScript.
const HAND_CODED_PATTERNS: &[(&str, PatternFn)] = &[
    // `^(?!__).+`
    ("^(?!__).+", |s| {
        !s.starts_with("__") && s.chars().next().is_some_and(|c| c != '\n')
    }),
    // `^(?!__.*\*).*$`: one line, and not `__` followed later by `*`.
    ("^(?!__.*\\*).*$", |s| {
        !s.contains('\n') && !(s.starts_with("__") && s[2..].contains('*'))
    }),
];
/// Keys the API schema requires but Cribl fills in when it loads a pack file, so leaving them
/// out of a pack is fine. Observed on 4.21.0: a route without `name` or `final` loads as
/// `name: ""`, `final: true` and routes events (docs/cribl-format-notes.md section 0).
const DEFAULTED_ON_LOAD: &[(&str, &str)] = &[("RouteConf", "name"), ("RouteConf", "final")];

struct Schema {
    version: String,
    defs: Map<String, Value>,
}

fn schema() -> &'static Schema {
    static S: OnceLock<Schema> = OnceLock::new();
    S.get_or_init(|| {
        let v: Value = serde_json::from_str(SCHEMA_JSON).expect("embedded schema/cribl.json");
        let mut defs = v["$defs"].as_object().expect("$defs").clone();
        for (def, key) in DEFAULTED_ON_LOAD {
            if let Some(Value::Array(req)) = defs.get_mut(*def).and_then(|d| d.get_mut("required"))
            {
                req.retain(|k| k != key);
            }
        }
        Schema {
            version: v["version"].as_str().expect("version").to_string(),
            defs,
        }
    })
}

/// The Cribl build the embedded schema comes from, e.g. `4.21.0-5bbb9984`.
pub fn cribl_version() -> &'static str {
    &schema().version
}

/// Adds a `schema-mismatch` warning for each problem in the pack's pipelines and route table.
/// Files that do not parse as YAML with string keys are skipped: other checks report those.
pub fn check_tree(tree: &PackTree, diags: &mut Diagnostics) {
    let custom: BTreeSet<String> = tree
        .paths()
        .filter_map(|p| p.strip_prefix(FUNCTIONS_DIR)?.split('/').next())
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect();
    for path in tree.paths() {
        let root = if pipeline_id_of(path).is_some() {
            // The API object wraps conf.yml as `conf`; validate conf.yml against that part.
            &schema().defs["Pipeline"]["properties"]["conf"]
        } else if path == ROUTES {
            &schema().defs["Routes"]
        } else {
            continue;
        };
        let Some(bytes) = tree.get(path) else {
            continue;
        };
        let Some(value) = parse(bytes) else {
            continue;
        };
        if value.is_null() {
            continue; // an empty or comment-only file has nothing to check
        }
        let mut v = Validator {
            custom: &custom,
            problems: Vec::new(),
        };
        v.check(&value, root, &mut Vec::new());
        for (at, problem) in tidy(v.problems) {
            let at = if at.is_empty() {
                String::new()
            } else {
                format!("{at}: ")
            };
            diags.push(Diag::new(
                Code::SchemaMismatch,
                Some(path),
                format!("{at}{problem} (Cribl {} schema)", cribl_version()),
            ));
        }
    }
}

/// YAML to JSON, with merge keys (`<<`) resolved as Cribl's YAML loader does. `None` if the file
/// does not parse, has a bad merge, or has a key that is not a string.
fn parse(bytes: &[u8]) -> Option<Value> {
    let mut y: serde_yaml_ng::Value = serde_yaml_ng::from_slice(bytes).ok()?;
    y.apply_merge().ok()?;
    serde_json::to_value(y).ok()
}

/// Removes repeats, and the enum problem of a key whose `unknown `key`` problem is reported
/// at its parent (one wrong value would otherwise give two warnings).
fn tidy(problems: Vec<(String, String)>) -> Vec<(String, String)> {
    let unknown_keys: BTreeSet<String> = problems
        .iter()
        .filter_map(|(at, p)| {
            let key = p.strip_prefix("unknown `")?.split('`').next()?;
            Some(if at.is_empty() {
                key.to_string()
            } else {
                format!("{at}.{key}")
            })
        })
        .collect();
    let mut seen = BTreeSet::new();
    problems
        .into_iter()
        .filter(|(at, p)| !(unknown_keys.contains(at) && p.contains(" is not one of: ")))
        .filter(|pr| seen.insert(pr.clone()))
        .collect()
}

/// `enum` membership; numbers compare by value, so `1.0` is `1`.
pub fn enum_contains(e: &[Value], v: &Value) -> bool {
    e.iter().any(|x| {
        x == v
            || matches!((x.as_f64(), v.as_f64()), (Some(a), Some(b)) if x.is_number() && v.is_number() && a == b)
    })
}

/// Whether the validator applies `p`: the `regex` crate compiles it, or it is hand-coded.
pub fn pattern_supported(p: &str) -> bool {
    pattern_matches(p, "").is_some()
}

struct Validator<'a> {
    custom: &'a BTreeSet<String>,
    problems: Vec<(String, String)>,
}

impl Validator<'_> {
    fn report(&mut self, at: &[String], problem: String) {
        self.problems.push((render(at), problem));
    }

    fn check(&mut self, v: &Value, s: &Value, at: &mut Vec<String>) {
        let Some(s) = s.as_object() else { return };
        if let Some(r) = s.get("$ref").and_then(Value::as_str) {
            let target = resolve(r);
            self.check(v, target, at);
        }
        if let Some(t) = s.get("type")
            && !type_ok(v, t)
        {
            let want = match t {
                Value::Array(ts) => ts
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" or "),
                other => other.as_str().unwrap_or("?").to_string(),
            };
            self.report(at, format!("expected {want}, found {}", kind(v)));
            return; // the remaining keywords would only repeat the type error
        }
        if let Some(e) = s.get("enum").and_then(Value::as_array)
            && !enum_contains(e, v)
        {
            self.report(at, format!("{} is not one of: {}", show(v), list(e)));
        }
        for sub in s
            .get("allOf")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            self.check(v, sub, at);
        }
        if let Some(branches) = s
            .get("oneOf")
            .or_else(|| s.get("anyOf"))
            .and_then(Value::as_array)
        {
            self.check_branches(v, branches, at);
        }
        match v {
            Value::Object(m) => self.check_object(m, s, at),
            Value::Array(items) => self.check_array(items, s, at),
            Value::String(text) => self.check_string(text, s, at),
            Value::Number(n) => self.check_number(n, s, at),
            _ => {}
        }
    }

    fn check_object(
        &mut self,
        m: &Map<String, Value>,
        s: &Map<String, Value>,
        at: &mut Vec<String>,
    ) {
        let props = s.get("properties").and_then(Value::as_object);
        for req in s
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(k) = req.as_str()
                && !m.contains_key(k)
            {
                self.report(at, format!("missing required key `{k}`"));
            }
        }
        for (k, val) in m {
            at.push(format!(".{k}"));
            match props.and_then(|p| p.get(k)) {
                Some(ps) => self.check(val, ps, at),
                None => match s.get("additionalProperties") {
                    Some(Value::Bool(false)) => {
                        at.pop();
                        self.report(at, format!("unknown key `{k}`"));
                        continue;
                    }
                    Some(extra @ Value::Object(_)) => self.check(val, extra, at),
                    _ => {}
                },
            }
            at.pop();
        }
    }

    fn check_array(&mut self, items: &[Value], s: &Map<String, Value>, at: &mut Vec<String>) {
        if let Some(n) = s.get("minItems").and_then(Value::as_u64)
            && (items.len() as u64) < n
        {
            self.report(at, format!("has {} items, fewer than {n}", items.len()));
        }
        if let Some(item_schema) = s.get("items") {
            for (i, item) in items.iter().enumerate() {
                let id = item.get(FUNCTION_ID).and_then(Value::as_str);
                at.push(match id {
                    Some(id) => format!("[{i}]({id})"),
                    None => format!("[{i}]"),
                });
                self.check(item, item_schema, at);
                at.pop();
            }
        }
    }

    fn check_string(&mut self, text: &str, s: &Map<String, Value>, at: &[String]) {
        let len = text.chars().count() as u64;
        if let Some(n) = s.get("minLength").and_then(Value::as_u64)
            && len < n
        {
            self.report(at, format!("is shorter than {n} characters"));
        }
        if let Some(n) = s.get("maxLength").and_then(Value::as_u64)
            && len > n
        {
            self.report(at, format!("is longer than {n} characters"));
        }
        if let Some(p) = s.get("pattern").and_then(Value::as_str)
            && pattern_matches(p, text) == Some(false)
        {
            self.report(
                at,
                format!("{} does not match the pattern `{p}`", show_str(text)),
            );
        }
    }

    fn check_number(&mut self, n: &serde_json::Number, s: &Map<String, Value>, at: &[String]) {
        let Some(x) = n.as_f64() else { return };
        if let Some(min) = s.get("minimum").and_then(Value::as_f64)
            && x < min
        {
            self.report(at, format!("{n} is less than the minimum {min}"));
        }
        if let Some(max) = s.get("maximum").and_then(Value::as_f64)
            && x > max
        {
            self.report(at, format!("{n} is more than the maximum {max}"));
        }
    }

    /// `oneOf`/`anyOf`. If every branch fixes one key to a set of values (as each function fixes
    /// `id`) and the value has that key, only the matching branch applies. Otherwise the value
    /// passes if any branch passes, and the problems of the closest branch are reported.
    fn check_branches(&mut self, v: &Value, branches: &[Value], at: &mut Vec<String>) {
        if let Some(key) = discriminator(branches)
            && let Some(tag) = v.get(&key)
        {
            if key == FUNCTION_ID && tag.as_str().is_some_and(|id| self.custom.contains(id)) {
                return; // a function this pack defines itself
            }
            let chosen: Vec<&Value> = branches
                .iter()
                .filter(|b| fixed_values(b, &key).is_some_and(|vals| vals.contains(tag)))
                .collect();
            if chosen.is_empty() {
                let problem = if key == FUNCTION_ID {
                    format!("unknown function {}", show_tick(tag))
                } else {
                    format!("unknown `{key}` {}", show_tick(tag))
                };
                self.report(at, problem);
                return;
            }
            return self.check_branches_any(v, &chosen, at);
        }
        let all: Vec<&Value> = branches.iter().collect();
        self.check_branches_any(v, &all, at);
    }

    fn check_branches_any(&mut self, v: &Value, branches: &[&Value], at: &mut Vec<String>) {
        let mut best: Option<Vec<(String, String)>> = None;
        let mut all = Vec::new();
        for b in branches {
            let mut sub = Validator {
                custom: self.custom,
                problems: Vec::new(),
            };
            sub.check(v, b, at);
            if sub.problems.is_empty() {
                return;
            }
            if best.as_ref().is_none_or(|p| sub.problems.len() < p.len()) {
                best = Some(sub.problems.clone());
            }
            all.push(sub.problems);
        }
        if let Some(p) = Self::type_only(&all) {
            self.problems.push(p);
            return;
        }
        self.problems.extend(best.unwrap_or_default());
    }

    /// When every branch fails only on its type at one place, one problem names all the types.
    fn type_only(branch_problems: &[Vec<(String, String)>]) -> Option<(String, String)> {
        let mut wants = Vec::new();
        let mut at_found: Option<(&str, &str)> = None;
        for problems in branch_problems {
            let [(at, p)] = problems.as_slice() else {
                return None;
            };
            let (want, found) = p.strip_prefix("expected ")?.split_once(", found ")?;
            if at_found.is_some_and(|af| af != (at.as_str(), found)) {
                return None;
            }
            at_found = Some((at, found));
            if !wants.contains(&want) {
                wants.push(want);
            }
        }
        let (at, found) = at_found?;
        Some((
            at.to_string(),
            format!("expected {}, found {found}", wants.join(" or ")),
        ))
    }
}

/// The key every branch fixes with an `enum`, looking through `$ref` and `allOf`.
fn discriminator(branches: &[Value]) -> Option<String> {
    let first = props_of(branches.first()?);
    first
        .keys()
        .find(|k| branches.iter().all(|b| fixed_values(b, k).is_some()))
        .cloned()
}

fn fixed_values(branch: &Value, key: &str) -> Option<Vec<Value>> {
    props_of(branch).get(key)?.get("enum")?.as_array().cloned()
}

/// The `properties` of a schema, merged across `$ref` and `allOf`.
fn props_of(s: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(m) = s.as_object() else { return out };
    if let Some(r) = m.get("$ref").and_then(Value::as_str) {
        out.extend(props_of(resolve(r)));
    }
    for sub in m
        .get("allOf")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        out.extend(props_of(sub));
    }
    if let Some(p) = m.get("properties").and_then(Value::as_object) {
        out.extend(p.clone());
    }
    out
}

fn resolve(r: &str) -> &'static Value {
    static NULL: Value = Value::Null;
    r.strip_prefix("#/$defs/")
        .and_then(|name| schema().defs.get(name))
        .unwrap_or(&NULL)
}

/// Whether `text` matches the schema pattern `p`; `None` if the pattern is not supported.
/// Like ECMAScript, a pattern matches anywhere unless it is anchored.
pub fn pattern_matches(p: &str, text: &str) -> Option<bool> {
    if let Some((_, f)) = HAND_CODED_PATTERNS.iter().find(|(q, _)| *q == p) {
        return Some(f(text));
    }
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Regex>>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    cache
        .entry(p.to_string())
        .or_insert_with(|| Regex::new(p).ok())
        .as_ref()
        .map(|re| re.is_match(text))
}

fn type_ok(v: &Value, t: &Value) -> bool {
    match t {
        Value::Array(ts) => ts.iter().any(|t| type_ok(v, t)),
        Value::String(t) => match t.as_str() {
            "object" => v.is_object(),
            "array" => v.is_array(),
            "string" => v.is_string(),
            "boolean" => v.is_boolean(),
            "null" => v.is_null(),
            "number" => v.is_number(),
            "integer" => {
                v.as_i64().is_some()
                    || v.as_u64().is_some()
                    || v.as_f64().is_some_and(|f| f.fract() == 0.0)
            }
            _ => true,
        },
        _ => true,
    }
}

fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_f64() => "number",
        Value::Number(_) => "integer",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn show(v: &Value) -> String {
    match v {
        Value::String(s) => show_str(s),
        other => other.to_string(),
    }
}

fn show_str(s: &str) -> String {
    format!("{s:?}")
}

fn show_tick(v: &Value) -> String {
    match v {
        Value::String(s) => format!("`{s}`"),
        other => format!("`{other}`"),
    }
}

fn list(e: &[Value]) -> String {
    let mut shown: Vec<String> = e.iter().take(MAX_ENUM_SHOWN).map(show).collect();
    if e.len() > MAX_ENUM_SHOWN {
        shown.push(format!("... ({} more)", e.len() - MAX_ENUM_SHOWN));
    }
    shown.join(", ")
}

/// `functions[1](chain).conf`: segments are `.key` or `[i]`/`[i](id)`.
fn render(at: &[String]) -> String {
    at.concat().trim_start_matches('.').to_string()
}
