//! Order-insensitive comparison of Cribl output events against expectations.

use serde_json::Value;

/// Keys Cribl adds or varies per run; a trailing `*` matches a prefix.
pub const DEFAULT_IGNORE: &[&str] = &["_time", "cribl", "cribl_*", "__*", "host", "_raw"];

fn ignored(key: &str, ignore: &[String]) -> bool {
    ignore.iter().any(|pat| match pat.strip_suffix('*') {
        Some(prefix) => key.starts_with(prefix),
        None => key == pat,
    })
}

/// JSON with object keys sorted at every level, independent of serde_json's map order.
fn canonical(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let fields: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", Value::String(k.clone()), canonical(&m[k])))
                .collect();
            format!("{{{}}}", fields.join(","))
        }
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(canonical).collect::<Vec<_>>().join(",")
        ),
        other => other.to_string(),
    }
}

/// Top-level keys matching `ignore` are dropped, then events are compared as sorted multisets.
fn normalised(events: &[Value], ignore: &[String]) -> Vec<String> {
    let mut out: Vec<String> = events
        .iter()
        .map(|e| match e {
            Value::Object(m) => {
                let kept = m
                    .iter()
                    .filter(|(k, _)| !ignored(k, ignore))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                canonical(&Value::Object(kept))
            }
            other => canonical(other),
        })
        .collect();
    out.sort();
    out
}

pub fn compare(actual: &[Value], expected: &[Value], ignore: &[String]) -> Result<(), String> {
    let got = normalised(actual, ignore);
    let want = normalised(expected, ignore);
    if got == want {
        return Ok(());
    }
    // Multiset difference in both directions.
    let mut unmatched = got.clone();
    let mut missing = Vec::new();
    for w in &want {
        match unmatched.iter().position(|g| g == w) {
            Some(i) => {
                unmatched.remove(i);
            }
            None => missing.push(w.as_str()),
        }
    }
    let mut msg = format!("got {} events, expected {}\n", got.len(), want.len());
    for m in missing {
        msg += &format!("  - missing:    {m}\n");
    }
    for u in &unmatched {
        msg += &format!("  + unexpected: {u}\n");
    }
    Err(msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn defaults() -> Vec<String> {
        DEFAULT_IGNORE.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn compare_ignores_order_and_volatile() {
        let actual = [json!({"a": 1, "_time": 5}), json!({"a": 2})];
        let expected = [json!({"a": 2}), json!({"a": 1})];
        assert_eq!(compare(&actual, &expected, &defaults()), Ok(()));
    }

    #[test]
    fn compare_reports_diff() {
        let err = compare(&[json!({"a": 1})], &[json!({"a": 2})], &defaults()).unwrap_err();
        assert!(err.contains("\"a\""), "{err}");
    }

    #[test]
    fn ignore_prefix_glob() {
        let actual = [json!({"a": 1, "cribl_pipe": "main"})];
        let expected = [json!({"a": 1})];
        assert_eq!(compare(&actual, &expected, &defaults()), Ok(()));
        let exact_only = vec!["cribl".to_string()];
        assert!(compare(&actual, &expected, &exact_only).is_err());
    }
}
