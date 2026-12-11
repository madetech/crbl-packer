//! End-to-end: build packs, import them into a real Cribl in Docker, push events
//! through them and compare the output. Run with
//! `cargo test --features e2e --test e2e -- --nocapture` (needs Docker).
#![cfg(feature = "e2e")]

#[path = "e2e/compare.rs"]
mod compare;
#[path = "e2e/cribl.rs"]
mod cribl;
#[path = "e2e/listener.rs"]
mod listener;

use std::path::{Path, PathBuf};
use std::time::Duration;

use crbl_packer::build_pack;
use serde_json::Value;

use compare::{DEFAULT_IGNORE, compare};
use cribl::Cribl;
use listener::Listener;

/// Cases with an `e2e/` directory of input and expected events, in run order.
const BEHAVIOUR: &[&str] = &[
    "parent-chain",
    "parent-inline",
    "nested",
    "final-chain",
    "final-inline",
];

/// (chain, inline) case pairs that must behave identically: `@include` is equivalent to Chain.
/// Their `input.ndjson` and `expected.ndjson` must be byte-identical.
const EQUIVALENT: &[(&str, &str)] = &[
    ("parent-chain", "parent-inline"),
    ("final-chain", "final-inline"),
];

fn cases_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cases")
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))
}

fn ndjson(text: &str) -> Result<Vec<Value>, String> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).map_err(|e| format!("bad NDJSON line ({e}): {l}")))
        .collect()
}

/// Builds the case's pack; errors (not warnings) fail the scenario.
fn build(case: &str) -> Result<Vec<u8>, String> {
    let result = build_pack(&cases_dir().join(case).join("src"));
    if result.diags.has_errors() {
        return Err(format!(
            "build failed:\n  {}",
            result.diags.sorted_lines().join("\n  ")
        ));
    }
    result.tree.to_crbl_bytes().map_err(|e| e.to_string())
}

/// Imports `bytes` as pack `case` and runs `body`. The pack is deleted before the
/// import (in case an earlier delete failed) and always deleted afterwards, whether
/// the import or `body` failed, so the next scenario starts clean.
fn with_pack<T>(
    cribl: &Cribl,
    case: &str,
    bytes: &[u8],
    body: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    cribl
        .delete_pack(case)
        .map_err(|e| format!("pre-import cleanup: {e}"))?;
    let outcome = cribl.import_pack(case, bytes).and_then(|()| body());
    let cleaned = cribl.delete_pack(case);
    match (outcome, cleaned) {
        (Ok(v), Ok(())) => Ok(v),
        (Err(e), Ok(())) => Err(e),
        (Ok(_), Err(c)) => Err(format!("cleanup: {c}")),
        (Err(e), Err(c)) => Err(format!("{e}\n  and cleanup: {c}")),
    }
}

/// Runs one behaviour case and returns the events Cribl emitted.
fn behaviour(cribl: &Cribl, listener: &Listener, case: &str) -> Result<Vec<Value>, String> {
    let dir = cases_dir().join(case).join("e2e");
    let input = read(&dir.join("input.ndjson"))?;
    let expected = ndjson(&read(&dir.join("expected.ndjson"))?)?;
    let mut ignore: Vec<String> = DEFAULT_IGNORE.iter().map(|s| s.to_string()).collect();
    ignore.extend(
        read(&dir.join("ignore.txt"))?
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned),
    );

    let bytes = build(case)?;
    with_pack(cribl, case, &bytes, || {
        cribl.route_to_pack(case, &listener.container_url())?;
        listener.clear();
        cribl.send(&input)?;
        let actual = listener.wait_for(expected.len(), Duration::from_secs(30));
        for e in &actual {
            println!("  {case} <- {e}");
        }
        compare(&actual, &expected, &ignore)?;
        // Defence in depth: Cribl strips `__*` fields at the destination anyway, so this can
        // hardly fire; the golden trees are the real guard on what the flags look like.
        let leaked: Vec<&Value> = actual
            .iter()
            .filter(|e| {
                e.as_object()
                    .is_some_and(|m| m.keys().any(|k| k.starts_with("__crblpacker")))
            })
            .collect();
        if !leaked.is_empty() {
            return Err(format!(
                "__crblpacker fields reached the output: {leaked:?}"
            ));
        }
        Ok(actual)
    })
}

/// Every other case whose golden output is a tree (no expected errors) must import.
fn import_only_cases() -> Vec<String> {
    let mut cases: Vec<String> = std::fs::read_dir(cases_dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.join("expected/tree").is_dir())
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .filter(|c| !BEHAVIOUR.contains(&c.as_str()))
        .collect();
    cases.sort();
    cases
}

fn import_only(cribl: &Cribl, case: &str) -> Result<(), String> {
    let bytes = build(case)?;
    with_pack(cribl, case, &bytes, || Ok(()))
}

#[test]
fn e2e() {
    let cribl = Cribl::start();
    let listener = Listener::start();
    let mut failures: Vec<String> = Vec::new();
    let mut report = |name: String, r: Result<(), String>| match r {
        Ok(()) => println!("PASS {name}"),
        Err(e) => {
            println!("FAIL {name}: {e}");
            failures.push(format!("{name}: {e}"));
        }
    };

    let mut outputs = std::collections::BTreeMap::new();
    for case in BEHAVIOUR {
        println!("--- behaviour {case}");
        let r = behaviour(&cribl, &listener, case).map(|events| {
            outputs.insert(*case, events);
        });
        report(format!("behaviour {case}"), r);
    }

    // The point of the exercise: @include must behave exactly like Chain.
    for (chain, inline) in EQUIVALENT {
        let chain_vs_inline = (|| {
            let path = |c: &str, f: &str| cases_dir().join(c).join("e2e").join(f);
            for f in ["input.ndjson", "expected.ndjson"] {
                if read(&path(chain, f))? != read(&path(inline, f))? {
                    return Err(format!("{f} files differ"));
                }
            }
            match (outputs.get(chain), outputs.get(inline)) {
                (Some(c), Some(i)) => {
                    let ignore: Vec<String> =
                        DEFAULT_IGNORE.iter().map(|s| s.to_string()).collect();
                    compare(i, c, &ignore)
                }
                _ => Err("a scenario of the pair failed, so outputs cannot be compared".to_owned()),
            }
        })();
        report(format!("{chain} == {inline}"), chain_vs_inline);
    }

    for case in import_only_cases() {
        println!("--- import {case}");
        let r = import_only(&cribl, &case);
        report(format!("import {case}"), r);
    }

    if !failures.is_empty() {
        panic!(
            "{} e2e scenario(s) failed:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
    println!("all e2e scenarios passed");
}
