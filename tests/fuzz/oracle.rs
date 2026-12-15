//! Decides from a preview response which cases Cribl rejected.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

use crbl_packer::diag::{Code, Diagnostics};
use crbl_packer::schema::check_tree;
use crbl_packer::tree::PackTree;
use serde_json::Value;

pub struct Preview {
    pub events: Vec<Value>,
    /// The error-level lines of Cribl's stderr.
    pub errors: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Accepted,
    Rejected(String),
}

pub fn parse_preview(body: &Value) -> Preview {
    let events = body["items"].as_array().cloned().unwrap_or_default();
    let errors = body["stderr"]
        .as_str()
        .unwrap_or_default()
        .split('\n')
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|l| l["level"] == "error")
        .collect();
    Preview { events, errors }
}

fn text<'a>(line: &'a Value, key: &str) -> &'a str {
    line[key].as_str().unwrap_or_default()
}

/// A verdict per id, from the error lines on channel `pipe:<id>`. Fails when the control event
/// did not come through, because then nothing in the response says anything about the cases.
pub fn pipeline_verdicts(p: &Preview, ids: &[String]) -> Result<BTreeMap<String, Verdict>, String> {
    if !p.events.iter().any(|e| e["fz_reached"] == "fz_target") {
        return Err("control event fz_target is missing from the preview".into());
    }
    Ok(ids
        .iter()
        .map(|id| {
            let channel = format!("pipe:{id}");
            let verdict = match p.errors.iter().find(|e| text(e, "channel") == channel) {
                Some(e) => Verdict::Rejected(format!(
                    "{}: {}",
                    text(e, "message"),
                    text(&e["error"], "message")
                )),
                None => Verdict::Accepted,
            };
            (id.clone(), verdict)
        })
        .collect())
}

/// Rejected when the pipeline manager or a route logged an error.
pub fn route_verdict(p: &Preview) -> Verdict {
    let found = p.errors.iter().find(|e| {
        let channel = text(e, "channel");
        text(e, "message").contains("pipeline mgr")
            || channel.starts_with("pipelineMgr")
            || channel.contains("route")
    });
    match found {
        None => Verdict::Accepted,
        Some(e) => {
            let mut reason = format!("{}: {}", text(e, "channel"), text(e, "message"));
            if let Some(m) = e["error"]["message"].as_str() {
                reason.push_str(": ");
                reason.push_str(m);
            }
            Verdict::Rejected(reason)
        }
    }
}

/// The reason of the table entry for function `id` whose error text is in `reason`, if any.
/// An entry excuses a rejection only when both the id and the text match. An entry with empty
/// text would excuse every rejection of its function, so it is refused.
pub fn excused<'a>(
    table: &'a [(&'a str, &'a str, &'a str)],
    id: &str,
    reason: &str,
) -> Option<&'a str> {
    for (entry, _, text) in table {
        assert!(
            !text.trim().is_empty(),
            "ENVIRONMENT_DEPENDENT entry {entry} has no error text"
        );
    }
    table
        .iter()
        .find(|(entry, _, text)| *entry == id && reason.contains(text))
        .map(|(_, why, _)| *why)
}

/// The files of `tree` that have a `schema-mismatch` warning.
pub fn warned(tree: &PackTree) -> BTreeSet<String> {
    let mut diags = Diagnostics::default();
    check_tree(tree, &mut diags);
    diags
        .items
        .iter()
        .filter(|d| d.code == Code::SchemaMismatch)
        .filter_map(|d| d.file.clone())
        .collect()
}
