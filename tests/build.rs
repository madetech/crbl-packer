use crbl_packer::diag::Code;
use crbl_packer::layout::pipeline_conf;
use crbl_packer::tree::PackTree;
use crbl_packer::{BuildResult, build_pack};
use std::path::Path;

fn write(dir: &Path, files: &[(&str, &str)]) {
    for (p, c) in files {
        let t = dir.join(p);
        std::fs::create_dir_all(t.parent().unwrap()).unwrap();
        std::fs::write(t, c).unwrap();
    }
}

fn has(r: &BuildResult, code: Code) -> bool {
    r.diags.items.iter().any(|d| d.code == code)
}

const PIPE: &str = "functions:\n- {id: eval, conf: {add: []}}\n";

#[test]
fn no_manifest_plain_content_passes_through() {
    let d = tempfile::tempdir().unwrap();
    let route = "id: default\nroutes:\n  - {id: a, pipeline: main, filter: 'true'}\n";
    write(
        d.path(),
        &[
            ("default/pipelines/main/conf.yml", "# keep\n"),
            ("default/pipelines/other/conf.yml", PIPE),
            ("default/pipelines/route.yml", route),
            ("package.json", "{}"),
        ],
    );
    let r = build_pack(d.path());
    assert!(r.diags.items.is_empty(), "{:?}", r.diags.items);
    assert_eq!(r.tree, PackTree::from_dir(d.path()).unwrap());
}

#[test]
fn no_manifest_at_refs_are_unknown_alias() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[
            (
                "default/pipelines/main/conf.yml",
                "functions:\n- {id: '@include', conf: {from: common, pipeline: y}}\n- {id: chain, conf: {processor: '@common/y'}}\n- {id: lookup, conf: {file: '@common/h.csv'}}\n",
            ),
            (
                "default/pipelines/route.yml",
                "id: default\nroutes:\n  - {id: a, pipeline: '@common/y', filter: 'true'}\n",
            ),
        ],
    );
    let r = build_pack(d.path());
    let codes: Vec<Code> = r.diags.items.iter().map(|i| i.code).collect();
    assert_eq!(codes, vec![Code::UnknownAlias; 4], "{:?}", r.diags.items);
}

#[test]
fn misnamed_manifest_is_error_and_not_copied() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[
            ("crbl-packer.yaml", "deps:\n  leaf: {path: ../leaf}\n"),
            ("default/pipelines/main/conf.yml", PIPE),
        ],
    );
    let r = build_pack(d.path());
    let diag = r
        .diags
        .items
        .iter()
        .find(|i| i.code == Code::ManifestInvalid)
        .unwrap_or_else(|| panic!("{:?}", r.diags.items));
    assert_eq!(diag.file.as_deref(), Some("crbl-packer.yaml"));
    assert!(diag.message.contains("crbl-packer.yml"), "{}", diag.message);
    assert!(!r.tree.contains("crbl-packer.yaml"));
}

#[test]
fn builds_dir_dependency() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[
            ("parent/crbl-packer.yml", "deps:\n  leaf: {path: ../leaf}\n"),
            (
                "parent/default/pipelines/main/conf.yml",
                "functions:\n- {id: chain, conf: {processor: '@leaf/normalize'}}\n",
            ),
            ("leaf/default/pipelines/normalize/conf.yml", PIPE),
        ],
    );
    let r = build_pack(&d.path().join("parent"));
    assert!(!r.diags.has_errors(), "{:?}", r.diags.items);
    assert!(r.tree.contains(&pipeline_conf("leaf__normalize")));
    assert!(!r.tree.contains("crbl-packer.yml"));
}

#[test]
fn nested_prefixes() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[
            ("parent/crbl-packer.yml", "deps:\n  mid: {path: ../mid}\n"),
            ("mid/crbl-packer.yml", "deps:\n  leaf: {path: ../leaf}\n"),
            ("leaf/default/pipelines/tag/conf.yml", PIPE),
            ("leaf/data/lookups/hosts.csv", "a,b\n"),
        ],
    );
    let r = build_pack(&d.path().join("parent"));
    assert!(!r.diags.has_errors(), "{:?}", r.diags.items);
    assert!(r.tree.contains("default/pipelines/mid__leaf__tag/conf.yml"));
    assert!(r.tree.contains("data/lookups/mid__leaf__hosts.csv"));
}

#[test]
fn dep_cycle_detected() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[
            ("a/crbl-packer.yml", "deps:\n  b: {path: ../b}\n"),
            ("b/crbl-packer.yml", "deps:\n  a: {path: ../a}\n"),
        ],
    );
    let r = build_pack(&d.path().join("a"));
    assert!(has(&r, Code::DepCycle), "{:?}", r.diags.items);
}

#[test]
fn missing_dep_reports_path() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[("p/crbl-packer.yml", "deps:\n  x: {path: ../nope}\n")],
    );
    let r = build_pack(&d.path().join("p"));
    let diag = r
        .diags
        .items
        .iter()
        .find(|i| i.code == Code::DepNotFound)
        .unwrap();
    assert!(diag.message.contains("nope"), "{}", diag.message);
}

#[test]
fn corrupt_crbl_dep_reports_path() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[
            ("p/crbl-packer.yml", "deps:\n  x: {path: ../bad.crbl}\n"),
            ("bad.crbl", "junk"),
        ],
    );
    let r = build_pack(&d.path().join("p"));
    let diag = r
        .diags
        .items
        .iter()
        .find(|i| i.code == Code::DepInvalid)
        .unwrap();
    assert!(diag.message.contains("bad.crbl"), "{}", diag.message);
}

#[test]
fn leftover_ref_in_manifestless_dep() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[
            ("p/crbl-packer.yml", "deps:\n  x: {path: ../dep}\n"),
            (
                "dep/default/pipelines/a/conf.yml",
                "functions:\n- {id: '@include', conf: {from: y, pipeline: z}}\n",
            ),
        ],
    );
    let r = build_pack(&d.path().join("p"));
    assert!(has(&r, Code::LeftoverRef), "{:?}", r.diags.items);
}

#[test]
fn crbl_dependency() {
    let d = tempfile::tempdir().unwrap();
    let crbl = format!(
        "{}/tests/fixtures/reference/reference.crbl",
        env!("CARGO_MANIFEST_DIR")
    );
    write(
        d.path(),
        &[(
            "crbl-packer.yml",
            &format!("deps:\n  ref: {{path: \"{crbl}\"}}\n"),
        )],
    );
    let r = build_pack(d.path());
    assert!(!r.diags.has_errors(), "{:?}", r.diags.items);
    assert!(r.tree.contains(&pipeline_conf("ref__outer")));
}
