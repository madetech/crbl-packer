//! Golden tests: build each fixture pack and compare with `expected/`.
//! Regenerate with `UPDATE_GOLDEN=1 cargo test --test golden` and review the diff.
//! Each case's `expected/` is fully generated: an update deletes and rewrites it, so never
//! hand-edit files there (hand-written e2e events live in `e2e/`).

use crbl_packer::build_pack;
use crbl_packer::tree::PackTree;
use pretty_assertions::assert_eq;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn cases_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cases")
}

/// Make diagnostics machine-independent by masking the repository root.
fn normalise(line: &str) -> String {
    let raw = env!("CARGO_MANIFEST_DIR");
    let mut line = line.to_owned();
    if let Ok(canon) = std::fs::canonicalize(raw) {
        line = line.replace(canon.to_string_lossy().as_ref(), "<root>");
    }
    line.replace(raw, "<root>")
}

fn collect(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                let rel = p
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, std::fs::read(&p).unwrap());
            }
        }
    }
    walk(dir, dir, &mut out);
    out
}

fn tree_files(tree: &PackTree) -> BTreeMap<String, Vec<u8>> {
    tree.paths()
        .map(|p| (p.to_owned(), tree.get(p).unwrap().to_vec()))
        .collect()
}

fn run_case(name: &str) {
    let case = cases_dir().join(name);
    let src = case.join("src");
    let expected = case.join("expected");
    let update = std::env::var("UPDATE_GOLDEN").as_deref() == Ok("1");

    let result = build_pack(&src);
    let diag_text = result
        .diags
        .sorted_lines()
        .iter()
        .map(|l| normalise(l))
        .collect::<Vec<_>>()
        .join("\n");
    let diag_file = expected.join("diagnostics.txt");
    let tree_dir = expected.join("tree");
    let has_errors = result.diags.has_errors();

    if update {
        let _ = std::fs::remove_dir_all(&expected);
        std::fs::create_dir_all(&expected).unwrap();
        if !diag_text.is_empty() {
            std::fs::write(&diag_file, format!("{diag_text}\n")).unwrap();
        }
        if !has_errors {
            result.tree.write_dir(&tree_dir).unwrap();
        }
        return;
    }

    let want_diags = std::fs::read_to_string(&diag_file).unwrap_or_default();
    assert_eq!(
        diag_text,
        want_diags.trim_end_matches('\n'),
        "diagnostics for {name}"
    );
    if has_errors {
        return;
    }

    let got = tree_files(&result.tree);
    let want = collect(&tree_dir);
    assert_eq!(
        got.keys().collect::<Vec<_>>(),
        want.keys().collect::<Vec<_>>(),
        "path set for {name}"
    );
    for (path, bytes) in &got {
        if bytes != &want[path] {
            assert_eq!(
                String::from_utf8_lossy(bytes),
                String::from_utf8_lossy(&want[path]),
                "{name}: {path}"
            );
            panic!("{name}: {path} differs in non-UTF-8 bytes");
        }
    }

    let a = result.tree.to_crbl_bytes().unwrap();
    let b = build_pack(&src).tree.to_crbl_bytes().unwrap();
    assert!(a == b, "{name}: .crbl output is not reproducible");
}

/// Cribl derives the pack id from package.json `name`, and the e2e harness
/// addresses packs by case name, so the two must match.
#[test]
fn package_names_match_case_names() {
    let mut checked = 0;
    for e in std::fs::read_dir(cases_dir()).unwrap() {
        let dir = e.unwrap().path();
        let Ok(bytes) = std::fs::read(dir.join("src/package.json")) else {
            continue;
        };
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let case = dir.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(v["name"].as_str(), Some(case.as_str()), "case {case}");
        checked += 1;
    }
    assert!(checked >= 11, "expected at least 11 cases, saw {checked}");
}

macro_rules! golden {
    ($t:ident, $n:literal) => {
        #[test]
        fn $t() {
            run_case($n)
        }
    };
}

golden!(parent_chain, "parent-chain");
golden!(parent_inline, "parent-inline");
golden!(nested, "nested");
golden!(crbl_dep, "crbl-dep");
golden!(err_collision, "err-collision");
golden!(err_unresolved, "err-unresolved");
golden!(err_cycle, "err-cycle");
golden!(err_include_final, "err-include-final");
golden!(warn_expr, "warn-expr");
golden!(final_chain, "final-chain");
golden!(final_inline, "final-inline");
golden!(scaffold, "scaffold");
