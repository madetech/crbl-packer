//! Schema fuzz against a real Cribl: whenever Cribl rejects a generated pipeline function or
//! route table, `crbl-packer`'s schema check must have warned on that file. Run with
//! `cargo test --features e2e --test fuzz -- --nocapture` (needs Docker). The seed and the number
//! of cases come from `CRBL_FUZZ_SEED`, `CRBL_FUZZ_CASES` and `CRBL_FUZZ_ROUTE_CASES`.
#![cfg(feature = "e2e")]

#[path = "fuzz/batch.rs"]
mod batch;
#[path = "fuzz/corpus.rs"]
mod corpus;
// The e2e harness has parts (webhook routing, sending) that only `tests/e2e.rs` uses.
#[allow(dead_code)]
#[path = "e2e/cribl.rs"]
mod cribl;
#[path = "fuzz/gen.rs"]
mod generator;
#[path = "fuzz/oracle.rs"]
mod oracle;
#[path = "fuzz/rng.rs"]
mod rng;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use crbl_packer::schema::cribl_version;
use crbl_packer::tree::PackTree;
use serde_json::{Value, json};

use batch::{Case, ROUTE_CASE, TARGET, events, pipeline_names, pipeline_pack, route_pack};
use corpus::{CorpusCase, Kind};
use cribl::Cribl;
use generator::{Generated, Mutation, Schema, baseline, mutate};
use oracle::{Preview, Verdict, excused, parse_preview, pipeline_verdicts, route_verdict, warned};
use rng::Rng;

const DEFAULT_SEED: u64 = 0x5eed_c0de;
const DEFAULT_CASES: usize = 600;
const DEFAULT_ROUTE_CASES: usize = 30;
const ROUTE_STREAM: u64 = 0x726f_7574_6573;
const RETRIES: usize = 4;
const BATCH_SIZE: usize = 100;
const BASELINES_PER_FUNCTION: usize = 2;

/// Rejections that depend on the Cribl environment, not on the schema: (function id, why,
/// error text). A rejection is excused only if the id and the text both match. Each text names
/// the missing thing; each was seen on Cribl 4.21 with a function the check accepts.
const ENVIRONMENT_DEPENDENT: &[(&str, &str, &str)] = &[
    (
        "geoip",
        "needs a MaxMind database file in Cribl's lookups directory",
        "ENOENT: no such file or directory, open '/opt/cribl/data/lookups/",
    ),
    (
        "lake_export",
        "needs a Cribl Lake dataset",
        "Couldn't export results to lake dataset",
    ),
    (
        "search_engine_export",
        "needs a Cribl Search engine dataset",
        "is not a search engine dataset",
    ),
    (
        "metrics_export",
        "needs Cribl's customer-metrics feature flag",
        "requires the customer-metrics feature flag",
    ),
    (
        "local_search_ruleset_runner",
        "dataset rulesets need Cribl's local search datasets",
        "Catch-all dataset main not found in list of local search datasets",
    ),
    ("redis", "names a Cribl secret", "Unknown secret"),
    (
        "redis",
        "reads a TLS key or certificate file on Cribl's host",
        "ENOENT: no such file or directory, open '",
    ),
    (
        "snmp_trap_serialize",
        "names a Cribl secret",
        "Unknown secret",
    ),
];

fn env_number(name: &str, default: u64) -> u64 {
    match std::env::var(name) {
        Err(_) => default,
        Ok(text) => {
            let text = text.trim().replace('_', "");
            let parsed = match text.strip_prefix("0x") {
                Some(hex) => u64::from_str_radix(hex, 16),
                None => text.parse(),
            };
            parsed.unwrap_or_else(|e| panic!("{name}={text}: {e}"))
        }
    }
}

/// A case with what is needed to report it.
struct FuzzCase {
    case: Case,
    mutation: String,
}

fn mutated(g: &Generated, rng: &mut Rng) -> (Value, String) {
    if rng.chance(1, 4) {
        return (g.value.clone(), "none (valid baseline)".into());
    }
    let m = *rng.pick(&Mutation::ALL);
    match mutate(g, m, rng) {
        Some((value, what)) => (value, what),
        None => (g.value.clone(), format!("none ({m:?} had no place)")),
    }
}

fn pipeline_cases(schema: &Schema, rng: &mut Rng, total: usize) -> Vec<FuzzCase> {
    let ids = schema.function_ids();
    let mut out = Vec::new();
    for id in &ids {
        for _ in 0..BASELINES_PER_FUNCTION {
            let g = baseline(schema, schema.function_schema(id), rng);
            out.push(FuzzCase {
                case: Case {
                    id: id.clone(),
                    function: g.value,
                },
                mutation: "none (baseline)".into(),
            });
        }
    }
    while out.len() < total {
        let id = rng.pick(&ids).clone();
        let g = baseline(schema, schema.function_schema(&id), rng);
        let (function, mutation) = mutated(&g, rng);
        out.push(FuzzCase {
            case: Case { id, function },
            mutation,
        });
    }
    out
}

fn yaml(v: &Value) -> String {
    serde_yaml_ng::to_string(v).expect("a Value serialises")
}

/// `preview_once`, tried again a few times: Cribl's API worker can restart under load, which
/// shows as a transient HTTP error.
fn preview_pack(
    cribl: &Cribl,
    pack_id: &str,
    tree: &PackTree,
    events: &[Value],
) -> Result<Preview, String> {
    let mut result = preview_once(cribl, pack_id, tree, events);
    for attempt in 1..=RETRIES {
        let Err(e) = &result else { break };
        println!("retry {attempt}/{RETRIES} after: {e}");
        std::thread::sleep(Duration::from_secs(5));
        result = preview_once(cribl, pack_id, tree, events);
    }
    result
}

/// Imports `tree` as `pack_id`, previews `events`, and always deletes the pack afterwards.
fn preview_once(
    cribl: &Cribl,
    pack_id: &str,
    tree: &PackTree,
    events: &[Value],
) -> Result<Preview, String> {
    let bytes = tree.to_crbl_bytes().map_err(|e| e.to_string())?;
    cribl
        .delete_pack(pack_id)
        .map_err(|e| format!("pre-import cleanup of {pack_id}: {e}"))?;
    let outcome = cribl
        .import_pack(pack_id, &bytes)
        .and_then(|()| cribl.preview(pack_id, events))
        .map(|body| parse_preview(&body));
    let cleaned = cribl.delete_pack(pack_id);
    match (outcome, cleaned) {
        (Ok(p), Ok(())) => Ok(p),
        (Err(e), Ok(())) => Err(format!("{pack_id}: {e}")),
        (Ok(_), Err(c)) => Err(format!("{pack_id}: cleanup: {c}")),
        (Err(e), Err(c)) => Err(format!("{pack_id}: {e}\n  and cleanup: {c}")),
    }
}

#[derive(Default)]
struct Tally {
    cases: usize,
    caught: usize,
    excused: usize,
    extra_warnings: usize,
    misses: usize,
}

struct Run {
    seed: u64,
    tallies: BTreeMap<String, Tally>,
    misses: Vec<String>,
}

impl Run {
    /// Applies the rule to one case: a rejection must have been warned on.
    fn record(
        &mut self,
        id: &str,
        kind: Kind,
        case: &Value,
        mutation: &str,
        verdict: &Verdict,
        was_warned: bool,
    ) {
        let t = self.tallies.entry(id.to_string()).or_default();
        t.cases += 1;
        let Verdict::Rejected(reason) = verdict else {
            if was_warned {
                t.extra_warnings += 1;
                // Printed so that a false positive of the check can be found and fixed.
                println!("extra warning: {id}: {mutation}: {case}");
            }
            return;
        };
        if excused(ENVIRONMENT_DEPENDENT, id, reason).is_some() {
            t.excused += 1;
        } else if was_warned {
            t.caught += 1;
        } else {
            t.misses += 1;
            let written = corpus::write(
                &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fuzz"),
                &CorpusCase {
                    cribl: cribl_version().to_string(),
                    kind,
                    reason: reason.clone(),
                    case: case.clone(),
                },
            );
            let file = match written {
                Ok(p) => p.display().to_string(),
                Err(e) => format!("(corpus write failed: {e})"),
            };
            self.misses.push(format!(
                "MISS seed={:#x} id={id}\n  mutation: {mutation}\n  Cribl: {reason}\n  corpus: {file}\n  case:\n{}",
                self.seed,
                yaml(case)
                    .lines()
                    .map(|l| format!("    {l}\n"))
                    .collect::<String>()
            ));
        }
    }
}

#[test]
fn fuzz() {
    let started = Instant::now();
    let seed = env_number("CRBL_FUZZ_SEED", DEFAULT_SEED);
    let total = env_number("CRBL_FUZZ_CASES", DEFAULT_CASES as u64) as usize;
    let route_total = env_number("CRBL_FUZZ_ROUTE_CASES", DEFAULT_ROUTE_CASES as u64) as usize;
    println!("fuzz: seed={seed:#x} cases={total} route cases={route_total}");

    let schema = Schema::load();
    let mut rng = Rng::new(seed);
    let cases = pipeline_cases(&schema, &mut rng, total);
    let cribl = Cribl::start();
    let mut run = Run {
        seed,
        tallies: BTreeMap::new(),
        misses: Vec::new(),
    };

    for (k, chunk) in cases.chunks(BATCH_SIZE).enumerate() {
        let pack_id = format!("fz-batch-{k}");
        let batch_cases: Vec<Case> = chunk
            .iter()
            .map(|c| Case {
                id: c.case.id.clone(),
                function: c.case.function.clone(),
            })
            .collect();
        let names = pipeline_names(&batch_cases);
        let tree = pipeline_pack(&pack_id, &batch_cases);
        let preview = preview_pack(&cribl, &pack_id, &tree, &events(&names))
            .unwrap_or_else(|e| panic!("infrastructure failure in batch {k}: {e}"));
        let verdicts = pipeline_verdicts(&preview, &names)
            .unwrap_or_else(|e| panic!("infrastructure failure in batch {k}: {e}"));
        let warned = warned(&tree);
        println!("batch {k}: {} cases", chunk.len());
        for (name, c) in names.iter().zip(chunk) {
            let file = format!("default/pipelines/{name}/conf.yml");
            run.record(
                &c.case.id,
                Kind::Pipeline,
                &c.case.function,
                &c.mutation,
                &verdicts[name],
                warned.contains(&file),
            );
        }
    }

    // Route cases have their own stream, so they do not change with `CRBL_FUZZ_CASES`.
    let mut route_rng = Rng::new(seed ^ ROUTE_STREAM);
    for k in 0..route_total {
        let g = batch::valid_route_table(&schema, &mut route_rng);
        let (table, mutation) = mutated(&g, &mut route_rng);
        println!("route case {k}: {mutation}");
        let pack_id = format!("fz-route-{k}");
        let tree = route_pack(&pack_id, &table);
        let preview = preview_pack(&cribl, &pack_id, &tree, &events(&[ROUTE_CASE.to_string()]))
            .unwrap_or_else(|e| panic!("infrastructure failure in route case {k}: {e}"));
        // The route table is the only variable in a route pack, so a lost control event is
        // the table's doing, not an infrastructure failure.
        let verdict = match route_verdict(&preview) {
            Verdict::Accepted
                if !preview
                    .events
                    .iter()
                    .any(|e| e["fz_reached"] == json!(TARGET)) =>
            {
                Verdict::Rejected("route table stopped the control event".into())
            }
            v => v,
        };
        let caught = warned(&tree).contains("default/pipelines/route.yml");
        run.record("routes", Kind::Routes, &table, &mutation, &verdict, caught);
    }

    print_summary(&run, started);
    if !run.misses.is_empty() {
        panic!(
            "{} miss(es): Cribl rejected a case that the schema check accepted.\n{}",
            run.misses.len(),
            run.misses.join("\n")
        );
    }
}

fn print_summary(run: &Run, started: Instant) {
    let sum = |f: fn(&Tally) -> usize| run.tallies.values().map(f).sum::<usize>();
    println!("\nper function: cases caught excused extra-warnings misses");
    for (id, t) in &run.tallies {
        println!(
            "  {id:<28} {:>4} {:>4} {:>4} {:>4} {:>4}",
            t.cases, t.caught, t.excused, t.extra_warnings, t.misses
        );
    }
    println!(
        "\nsummary: seed={:#x} cases={} caught={} excused={} extra warnings={} misses={} in {:.1}s",
        run.seed,
        sum(|t| t.cases),
        sum(|t| t.caught),
        sum(|t| t.excused),
        sum(|t| t.extra_warnings),
        sum(|t| t.misses),
        started.elapsed().as_secs_f64()
    );
}
