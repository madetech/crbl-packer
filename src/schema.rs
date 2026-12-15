//! Checks a built pack against Cribl's own pipeline and route schemas.
//!
//! `schema/cribl.json` is extracted from Cribl's OpenAPI spec by
//! `examples/extract_cribl_schema.rs` (docs/cribl-format-notes.md section 0). These are the
//! schemas of the REST API objects, which have the same shape as the pack files, so a mismatch is
//! a warning: Cribl's importer may still accept the file.
//!
//! The validator covers the keywords the extracted schemas use: `$ref`, `type`, `properties`,
//! `required`, `additionalProperties`, `items`, `enum`, `allOf`, `anyOf`, `oneOf`, `minimum`,
//! `maximum`, `minLength`, `maxLength`, `minItems`, `maxItems` and `pattern`. Other keywords are
//! ignored. `oneOf` is treated as "at least one", so overlapping branches never cause a false
//! warning.
//!
//! The API schema is looser than Cribl's function loader. Overlays (`*_AT_RUNTIME`,
//! `SEARCH_ONLY_FUNCTIONS`) add what the loader was seen to need on Cribl 4.21. Cribl does not
//! load a function with `disabled: true`, so the overlays do not apply to it; the API schema does.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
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
    "maxItems",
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

// The overlays below encode what Cribl's function loader needs beyond the API schema: a pack
// function that breaks one of them loads in no pipeline. Each was observed on 4.21.0 by the
// schema fuzz suite or a preview probe (docs/cribl-format-notes.md section 0); each comment
// quotes Cribl's load error. Definitions and keys are checked to exist when the schema loads.
// They do not apply to a function with `disabled: true`: in preview, Cribl 4.21 gave no load
// error for a disabled Lookup without `inFields`, Flatten without `fields`, Code with empty
// `code`, Send without `mode`, Sort with `topN` > `maxEvents`, `join` or `window`.

/// Keys the function loader needs, although the API schema leaves them optional: (definition,
/// key).
const REQUIRED_AT_RUNTIME: &[(&str, &str)] = &[
    // "t.fields is not iterable"
    ("FunctionConfSchemaFlatten", "fields"),
    // "Cannot read properties of undefined (reading 'forEach')"
    ("FunctionConfSchemaLookup", "inFields"),
    // "Cannot read properties of undefined (reading 'filter')"
    ("FunctionConfSchemaSidlookup", "fields"),
    // "Code can't be left empty!"
    ("FunctionConfSchemaCode", "code"),
    // "Unsupported OTLP version undefined"
    ("FunctionConfSchemaOtlpTraces", "otlpVersion"),
    // "missing required parameter: regex"
    ("FunctionConfSchemaRegexFilter", "regex"),
    // "destination required for store type lookup"
    ("FunctionConfSchemaStore", "destination"),
    // "sendUrlTemplate field is required"
    ("FunctionConfSchemaSend", "sendUrlTemplate"),
    // Without `mode`, Send runs as `sender`; see ALLOWED_AT_RUNTIME.
    ("FunctionConfSchemaSend", "mode"),
    // "stageId field is required"
    ("FunctionConfSchemaJoin", "stageId"),
    // "Ruleset type and ID (or full ruleset) are required"
    ("FunctionConfSchemaLocalSearchRulesetRunner", "rulesetType"),
    // "Missing headers=[\"cef_version\",...]"
    ("FunctionConfSchemaCef", "header"),
    // Redis cluster and sentinel: "Cannot read properties of undefined (reading 'map')"
    ("RedisDeploymentTypeCluster", "rootNodes"),
    ("RedisDeploymentTypeSentinel", "rootNodes"),
];

/// What the function loader refuses as empty.
#[derive(Clone, Copy)]
enum Empty {
    /// A list with no items, or the string `""`: the loader tests the value for truth.
    NoItemsOrChars,
    /// A string that is `""` or only white space: the loader trims it first.
    OnlyWhiteSpace,
}

/// Lists and strings the function loader refuses when empty: (definition, key, what is empty).
const NON_EMPTY_AT_RUNTIME: &[(&str, &str, Empty)] = &[
    // "Code can't be left empty!"; code/index.js: `t.code=t.code?t.code.trim():""` then
    // `if(!t.code)throw`. Probe: "  \n\t " fails, " 1 " loads.
    ("FunctionConfSchemaCode", "code", Empty::OnlyWhiteSpace),
    // "Templates configuration is required and cannot be empty"
    (
        "FunctionConfSchemaHandlebars",
        "templates",
        Empty::NoItemsOrChars,
    ),
    // "missing required parameter: regex"; regex_filter/index.js: `if(r.regex){...}else{throw`.
    // Probe: "" fails, " " loads.
    (
        "FunctionConfSchemaRegexFilter",
        "regex",
        Empty::NoItemsOrChars,
    ),
    // "destination required for store type lookup"; store/index.js tests `t.destination` for
    // truth. Probe: "" fails, " " loads.
    (
        "FunctionConfSchemaStore",
        "destination",
        Empty::NoItemsOrChars,
    ),
    // "sendUrlTemplate field is required"; send/index.js: `if(!sendUrlTemplate)throw`. Probe: ""
    // fails, " " loads.
    (
        "FunctionConfSchemaSend",
        "sendUrlTemplate",
        Empty::NoItemsOrChars,
    ),
];

/// The pattern for `Empty::OnlyWhiteSpace`: one character that ECMAScript's `String.trim` keeps
/// (not WhiteSpace or LineTerminator). `\s` would differ: it matches U+0085 and not U+FEFF.
const NOT_ONLY_WHITE_SPACE: &str = "[^\\t\\n\\x{0B}\\x{0C}\\r \\x{A0}\\x{1680}\\x{2000}-\\x{200A}\\x{2028}\\x{2029}\\x{202F}\\x{205F}\\x{3000}\\x{FEFF}]";

/// The only values the function loader takes for a key the API schema leaves open or wider:
/// (definition, key, values).
///
/// Each entry needs evidence from Cribl's code or a probe that every other value fails. The fuzz
/// suite cannot find an entry that leaves out a value Cribl loads: it generates functions from
/// these overlaid definitions, so it never tries such a value.
const ALLOWED_AT_RUNTIME: &[(&str, &str, &[&str])] = &[
    // "invalid store type: a"
    ("FunctionConfSchemaStore", "type", &["lookup"]),
    // "Invalid value for compress option: undefined"
    (
        "FunctionConfSchemaStore",
        "compress",
        &["true", "false", "auto"],
    ),
    // `sender` mode: "Cannot read properties of undefined (reading 'createDestination')". Its
    // destination is a Cribl Search job, which Cribl Stream does not have.
    ("FunctionConfSchemaSend", "mode", &["metrics"]),
];

/// Rules that tie keys together: (definition, message, JSON Schema the definition must also
/// match). When the rule fails, the message is the warning.
const RULES_AT_RUNTIME: &[(&str, &str, &str)] = &[
    // "Missing headers=[...]" unless there are exactly seven, "Invalid headers=a" for another name.
    (
        "FunctionConfSchemaCef",
        "",
        r#"{"properties": {"header": {"minItems": 7, "maxItems": 7, "items": {
            "required": ["name"],
            "properties": {"name": {"enum": ["cef_version", "device_vendor", "device_product",
                "device_version", "device_event_class_id", "name", "severity"]}}}}}}"#,
    ),
    // "Cannot read properties of undefined (reading 'offsets')"
    (
        "FunctionConfSchemaAutoTimestamp",
        "needs `defaultTimezone` when `timestamps` has items",
        r#"{"anyOf": [{"required": ["defaultTimezone"]},
            {"properties": {"timestamps": {"maxItems": 0}}}]}"#,
    ),
    // "Invalid arguments - Must specify at least 1 field to lookup!"
    (
        "FunctionConfSchemaDnsLookup",
        "needs a non-empty `dnsLookupFields` or `reverseLookupFields`",
        r#"{"anyOf": [
            {"required": ["dnsLookupFields"], "properties": {"dnsLookupFields": {"minItems": 1}}},
            {"required": ["reverseLookupFields"],
             "properties": {"reverseLookupFields": {"minItems": 1}}}]}"#,
    ),
    // "'Fields to serialize' is required when an order dependent serialization type is
    // specified."
    (
        "FunctionConfSchemaSerialize",
        "type csv, elff or clf needs a non-empty `fields`",
        r#"{"anyOf": [{"properties": {"type": {"enum": ["kvp", "json", "delim"]}}},
            {"required": ["fields"], "properties": {"fields": {"minItems": 1}}}]}"#,
    ),
    // "Ruleset type and ID (or full ruleset) are required"
    (
        "FunctionConfSchemaLocalSearchRulesetRunner",
        "needs `rulesetId` or `ruleset`",
        r#"{"anyOf": [{"required": ["rulesetId"]}, {"required": ["ruleset"]}]}"#,
    ),
    // "invalid value for rowLimit in mv-expand configuration"; mv_expand/index.js: unless
    // `r.rowLimit==null`, `if(rowLimit<1||rowLimit>Number.MAX_SAFE_INTEGER||
    // Math.floor(rowLimit)!==rowLimit)throw`. Probe: 0, -1 and 1.5 fail; 1, 5.0, null and no
    // `rowLimit` load.
    (
        "FunctionConfSchemaMvExpand",
        "`rowLimit` must be a whole number from 1 to 9007199254740991",
        r#"{"properties": {"rowLimit": {"type": ["integer", "null"], "minimum": 1,
            "maximum": 9007199254740991}}}"#,
    ),
    // send/index.js: `if(mode==="metrics"&&tee){mode=SENDER_MODE}`, then `sender` fails with
    // "Cannot read properties of undefined (reading 'createDestination')" (see
    // ALLOWED_AT_RUNTIME). Probe: `tee: true` fails; `tee: false` and no `tee` load.
    (
        "FunctionConfSchemaSend",
        "mode `metrics` with `tee: true` runs as `sender`, which Cribl Stream cannot load",
        r#"{"properties": {"tee": {"enum": [false]}}}"#,
    ),
];

/// Two lists of a definition that must have the same number of items: (definition, list, the
/// list it must match).
const SAME_LENGTH_AT_RUNTIME: &[(&str, &str, &str)] = &[
    // "targetNames configuration isn't matching the number of sourceFields entries"
    ("FunctionConfSchemaMvExpand", "targetNames", "sourceFields"),
];

/// Two numbers of a definition where the first, when both are set, must not be more than the
/// second: (definition, number, its limit, the limits the rule applies to). Outside that range
/// the loader ignores or changes the numbers.
const AT_MOST_AT_RUNTIME: &[(&str, &str, &str, Range<f64>)] = &[
    // "invalid topN for QuickSortProvider (greater than maxEvents)". sort/index.js:
    // `if(!(t.topN<D||t.maxEvents<D)){t.topN=D}` with D = DEFAULT_SORT_MAX_EVENTS_IN_MEMORY, then
    // `if(t.topN)s.topN=t.topN` and `if(t.maxEvents)s.maxEvents=t.maxEvents`. So `maxEvents: 0`
    // is ignored, and with `maxEvents` >= D any `topN` loads. D is 10000 (Cribl logged "applying
    // implicit topN to sort" with `topN: 10000`). Probe: 57/0, 10001/10000 and 2e12/1e12 load;
    // 57/18, 10000/9999 and 2/1.5 fail. (`maxEvents` below 1 fails another way: "invalid
    // maxEvents for QuickSortProvider".)
    ("FunctionConfSchemaSort", "topN", "maxEvents", 1.0..10000.0),
];

/// Cribl Search operators that Cribl Stream fails to load whatever their conf (function ids).
pub const SEARCH_ONLY_FUNCTIONS: &[&str] = &[
    // join and union: "Cannot read properties of undefined (reading 'getRepo')", with every key
    // set.
    "join", "union",
    // "window is not defined"; for a known window function ("prev", "row_number"): "multiple
    // window function declarations with same name".
    "window",
];

/// Keywords the overlays add, which `schema/cribl.json` never has.
const RULE_MESSAGE: &str = "crbl:message";
const SAME_LENGTH: &str = "crbl:sameLength";
const AT_MOST: &str = "crbl:atMost";

struct Schema {
    version: String,
    /// The API schema with the overlays: what the check applies to an enabled function.
    defs: Map<String, Value>,
    /// The API schema alone: what the check applies to a function with `disabled: true`.
    api_defs: Map<String, Value>,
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
        let api_defs = defs.clone();
        overlay_runtime(&mut defs);
        Schema {
            version: v["version"].as_str().expect("version").to_string(),
            defs,
            api_defs,
        }
    })
}

/// Adds what the function loader needs to the API schema's definitions (the `*_AT_RUNTIME`
/// overlays). Panics if an overlay names a definition or key the schema does not have, so a
/// re-extracted schema cannot quietly drop one.
fn overlay_runtime(defs: &mut Map<String, Value>) {
    fn def<'a>(defs: &'a mut Map<String, Value>, name: &str) -> &'a mut Map<String, Value> {
        defs.get_mut(name)
            .and_then(Value::as_object_mut)
            .unwrap_or_else(|| panic!("runtime overlay: no definition {name}"))
    }
    fn prop<'a>(defs: &'a mut Map<String, Value>, name: &str, key: &str) -> &'a mut Value {
        def(defs, name)
            .get_mut("properties")
            .and_then(|p| p.get_mut(key))
            .unwrap_or_else(|| panic!("runtime overlay: no property {name}.{key}"))
    }
    fn push(d: &mut Map<String, Value>, keyword: &str, item: Value) {
        if let Value::Array(a) = d.entry(keyword).or_insert_with(|| Value::Array(Vec::new())) {
            a.push(item);
        }
    }
    for (name, key) in REQUIRED_AT_RUNTIME {
        prop(defs, name, key);
        push(def(defs, name), "required", Value::from(*key));
    }
    for (name, key, empty) in NON_EMPTY_AT_RUNTIME {
        let p = prop(defs, name, key);
        match (empty, p["type"] == "array") {
            (Empty::OnlyWhiteSpace, _) => p["pattern"] = Value::from(NOT_ONLY_WHITE_SPACE),
            (Empty::NoItemsOrChars, true) => p["minItems"] = Value::from(1),
            (Empty::NoItemsOrChars, false) => p["minLength"] = Value::from(1),
        }
    }
    for (name, key, values) in ALLOWED_AT_RUNTIME {
        prop(defs, name, key)["enum"] = Value::from(values.to_vec());
    }
    for (name, message, rule) in RULES_AT_RUNTIME {
        let mut rule: Value = serde_json::from_str(rule)
            .unwrap_or_else(|e| panic!("runtime overlay: rule for {name}: {e}"));
        if !message.is_empty() {
            rule[RULE_MESSAGE] = Value::from(*message);
        }
        push(def(defs, name), "allOf", rule);
    }
    for (name, list, other) in SAME_LENGTH_AT_RUNTIME {
        prop(defs, name, list);
        prop(defs, name, other);
        push(
            def(defs, name),
            SAME_LENGTH,
            Value::from(vec![*list, *other]),
        );
    }
    for (name, number, limit, range) in AT_MOST_AT_RUNTIME {
        prop(defs, name, number);
        prop(defs, name, limit);
        push(
            def(defs, name),
            AT_MOST,
            serde_json::json!([number, limit, range.start, range.end]),
        );
    }
}

/// The schema definitions the check applies: `schema/cribl.json` with the overlays of this
/// module. Test generators use it to build what the check accepts.
pub fn defs() -> &'static Map<String, Value> {
    &schema().defs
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
            defs: &schema().defs,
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
    /// The definitions `$ref`s resolve in: with the overlays, or for a disabled function without.
    defs: &'static Map<String, Value>,
    problems: Vec<(String, String)>,
}

impl Validator<'_> {
    fn report(&mut self, at: &[String], problem: String) {
        self.problems.push((render(at), problem));
    }

    /// A validator for a part whose problems are reported, or not, by this one.
    fn sub(&self) -> Validator<'_> {
        Validator {
            custom: self.custom,
            defs: self.defs,
            problems: Vec::new(),
        }
    }

    fn check(&mut self, v: &Value, s: &Value, at: &mut Vec<String>) {
        let Some(s) = s.as_object() else { return };
        if let Some(message) = s.get(RULE_MESSAGE).and_then(Value::as_str) {
            // A runtime rule: one warning in its own words, not the problems of its parts.
            let mut sub = self.sub();
            let mut inner = s.clone();
            inner.remove(RULE_MESSAGE);
            sub.check(v, &Value::Object(inner), at);
            if !sub.problems.is_empty() {
                self.report(at, message.to_string());
            }
            return;
        }
        if let Some(r) = s.get("$ref").and_then(Value::as_str) {
            let target = resolve(self.defs, r);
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
        for pair in s
            .get(SAME_LENGTH)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let len = |i: usize| {
                let key = pair.get(i)?.as_str()?;
                Some((key, m.get(key)?.as_array()?.len()))
            };
            if let (Some((list, n)), Some((other, want))) = (len(0), len(1))
                && n != want
            {
                self.report(
                    at,
                    format!("`{list}` has {n} items but `{other}` has {want}; they must match"),
                );
            }
        }
        for pair in s
            .get(AT_MOST)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let number = |i: usize| {
                let key = pair.get(i)?.as_str()?;
                Some((key, m.get(key)?.as_f64()?))
            };
            let applies = |max: f64| {
                let bound = |i: usize| pair.get(i).and_then(Value::as_f64);
                bound(2).is_none_or(|lo| max >= lo) && bound(3).is_none_or(|hi| max < hi)
            };
            if let (Some((key, x)), Some((limit, max))) = (number(0), number(1))
                && applies(max)
                && x > max
            {
                self.report(
                    at,
                    format!("`{key}` is {x}, more than `{limit}` ({max}); it must not be"),
                );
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
        if let Some(n) = s.get("maxItems").and_then(Value::as_u64)
            && (items.len() as u64) > n
        {
            self.report(at, format!("has {} items, more than {n}", items.len()));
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
            let problem = if p == NOT_ONLY_WHITE_SPACE {
                "is empty or only white space".to_string()
            } else {
                format!("{} does not match the pattern `{p}`", show_str(text))
            };
            self.report(at, problem);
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
        if let Some(key) = discriminator(self.defs, branches)
            && let Some(tag) = v.get(&key)
        {
            if key == FUNCTION_ID && tag.as_str().is_some_and(|id| self.custom.contains(id)) {
                return; // a function this pack defines itself
            }
            // Cribl does not load a disabled function, so only the API schema applies to it.
            let disabled = key == FUNCTION_ID && v.get("disabled") == Some(&Value::Bool(true));
            let defs = self.defs;
            if disabled {
                self.defs = &schema().api_defs;
            }
            if key == FUNCTION_ID
                && !disabled
                && let Some(id) = tag.as_str()
                && SEARCH_ONLY_FUNCTIONS.contains(&id)
            {
                self.report(
                    at,
                    format!(
                        "function `{id}` runs only in Cribl Search; Cribl Stream cannot load it"
                    ),
                );
            }
            let chosen: Vec<&Value> = branches
                .iter()
                .filter(|b| fixed_values(self.defs, b, &key).is_some_and(|vals| vals.contains(tag)))
                .collect();
            if chosen.is_empty() {
                let problem = if key == FUNCTION_ID {
                    format!("unknown function {}", show_tick(tag))
                } else {
                    format!("unknown `{key}` {}", show_tick(tag))
                };
                self.report(at, problem);
            } else {
                self.check_branches_any(v, &chosen, at);
            }
            self.defs = defs;
            return;
        }
        let all: Vec<&Value> = branches.iter().collect();
        self.check_branches_any(v, &all, at);
    }

    fn check_branches_any(&mut self, v: &Value, branches: &[&Value], at: &mut Vec<String>) {
        let mut best: Option<Vec<(String, String)>> = None;
        let mut all = Vec::new();
        for b in branches {
            let mut sub = self.sub();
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
fn discriminator(defs: &Map<String, Value>, branches: &[Value]) -> Option<String> {
    let first = props_of(defs, branches.first()?);
    first
        .keys()
        .find(|k| branches.iter().all(|b| fixed_values(defs, b, k).is_some()))
        .cloned()
}

fn fixed_values(defs: &Map<String, Value>, branch: &Value, key: &str) -> Option<Vec<Value>> {
    props_of(defs, branch)
        .get(key)?
        .get("enum")?
        .as_array()
        .cloned()
}

/// The `properties` of a schema, merged across `$ref` and `allOf`.
fn props_of(defs: &Map<String, Value>, s: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(m) = s.as_object() else { return out };
    if let Some(r) = m.get("$ref").and_then(Value::as_str) {
        out.extend(props_of(defs, resolve(defs, r)));
    }
    for sub in m
        .get("allOf")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        out.extend(props_of(defs, sub));
    }
    if let Some(p) = m.get("properties").and_then(Value::as_object) {
        out.extend(p.clone());
    }
    out
}

fn resolve<'a>(defs: &'a Map<String, Value>, r: &str) -> &'a Value {
    static NULL: Value = Value::Null;
    r.strip_prefix("#/$defs/")
        .and_then(|name| defs.get(name))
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
