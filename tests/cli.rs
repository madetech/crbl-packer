mod common;

use assert_cmd::Command;
use crbl_packer::tree::PackTree;
use predicates::prelude::*;
use std::fs;
use std::path::Path;

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

const CHAIN: &str = "output: default\nfunctions:\n  - id: chain\n    filter: 'true'\n    conf:\n      processor: \"@leaf/normalize\"\n";
const PLAIN: &str = "output: default\nfunctions:\n  - id: eval\n    filter: 'true'\n    conf:\n      add:\n        - name: x\n          value: '1'\n";

fn leaf(dir: &Path, normalize: &str) {
    write(dir, "default/pipelines/normalize/conf.yml", normalize);
    write(dir, "data/lookups/hosts.csv", "a,b\n1,2\n");
    write(dir, "data/lookups/hosts.yml", "id: hosts.csv\n");
}

/// Returns (tempdir, parent src dir).
fn fixture(parent_conf: &str, leaf_conf: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let leaf_dir = t.path().join("leaf");
    leaf(&leaf_dir, leaf_conf);
    let parent = t.path().join("parent");
    write(
        &parent,
        "crbl-packer.yml",
        &format!("deps:\n  leaf:\n    path: {}\n", leaf_dir.display()),
    );
    write(&parent, "default/pipelines/main/conf.yml", parent_conf);
    (t, parent)
}

fn bin() -> Command {
    Command::cargo_bin("crbl-packer").unwrap()
}

#[test]
fn build_writes_crbl() {
    let (t, parent) = fixture(CHAIN, PLAIN);
    let out = t.path().join("out.crbl");
    bin()
        .arg("build")
        .arg(&parent)
        .arg("-o")
        .arg(&out)
        .assert()
        .success()
        .stdout(predicate::str::contains("wrote"));
    assert!(out.exists());
    PackTree::from_crbl(&out).unwrap();
}

#[test]
fn build_out_dir_writes_tree() {
    let (t, parent) = fixture(CHAIN, PLAIN);
    let out = t.path().join("out.crbl");
    let dir = t.path().join("expanded");
    bin()
        .arg("build")
        .arg(&parent)
        .arg("-o")
        .arg(&out)
        .arg("--out-dir")
        .arg(&dir)
        .assert()
        .success();
    assert!(
        dir.join("default/pipelines/leaf__normalize/conf.yml")
            .exists()
    );
}

#[test]
fn check_writes_nothing() {
    let (t, parent) = fixture(CHAIN, PLAIN);
    let before = fs::read_dir(t.path()).unwrap().count();
    bin()
        .arg("check")
        .arg(&parent)
        .assert()
        .success()
        .stdout(predicate::str::is_empty());
    assert_eq!(fs::read_dir(t.path()).unwrap().count(), before);
}

#[test]
fn errors_exit_1_and_list_all() {
    let bad = "output: default\nfunctions:\n  - id: chain\n    filter: 'true'\n    conf:\n      processor: \"@nope/x\"\n  - id: chain\n    filter: 'true'\n    conf:\n      processor: \"@leaf/missing\"\n";
    let (t, parent) = fixture(bad, PLAIN);
    let out = t.path().join("out.crbl");
    let assert = bin()
        .arg("build")
        .arg(&parent)
        .arg("-o")
        .arg(&out)
        .assert()
        .code(1);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert_eq!(
        stderr.lines().filter(|l| l.starts_with("error[")).count(),
        2,
        "{stderr}"
    );
    assert!(!out.exists());
}

#[test]
fn failed_build_keeps_existing_output() {
    let bad = "output: default\nfunctions:\n  - id: chain\n    filter: 'true'\n    conf:\n      processor: \"@nope/x\"\n";
    let (t, parent) = fixture(bad, PLAIN);
    let out = t.path().join("out.crbl");
    fs::write(&out, "OLD").unwrap();
    bin()
        .arg("build")
        .arg(&parent)
        .arg("-o")
        .arg(&out)
        .assert()
        .code(1);
    assert_eq!(fs::read_to_string(&out).unwrap(), "OLD");
}

#[test]
fn deny_warnings() {
    let warn_leaf = "output: default\nfunctions:\n  - id: eval\n    filter: 'true'\n    conf:\n      add:\n        - name: f\n          value: \"'hosts.csv'\"\n";
    let (t, parent) = fixture(CHAIN, warn_leaf);
    let out = t.path().join("out.crbl");
    bin()
        .arg("build")
        .arg(&parent)
        .arg("-o")
        .arg(&out)
        .assert()
        .success()
        .stderr(predicate::str::contains("warning[unrewritten-name]"));
    fs::remove_file(&out).unwrap();
    bin()
        .arg("build")
        .arg(&parent)
        .arg("-o")
        .arg(&out)
        .arg("--deny-warnings")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("warning[unrewritten-name]"));
    assert!(!out.exists());
}

#[test]
fn failed_out_dir_leaves_no_crbl() {
    let (t, parent) = fixture(CHAIN, PLAIN);
    let out = t.path().join("out.crbl");
    let not_a_dir = t.path().join("file");
    fs::write(&not_a_dir, "x").unwrap();
    bin()
        .arg("build")
        .arg(&parent)
        .arg("-o")
        .arg(&out)
        .arg("--out-dir")
        .arg(&not_a_dir)
        .assert()
        .code(1);
    assert!(!out.exists());
}

/// Output paths inside <SRC> would be packed into the next build, so they are refused.
#[test]
fn outputs_inside_src_are_rejected() {
    let (t, parent) = fixture(CHAIN, PLAIN);
    let outside = t.path().join("out.crbl");
    let cases: Vec<Vec<std::ffi::OsString>> = vec![
        vec!["-o".into(), parent.join("out.crbl").into()],
        vec!["-o".into(), parent.join("new/dir/out.crbl").into()],
        vec!["-o".into(), parent.join("../parent/out.crbl").into()],
        vec![
            "-o".into(),
            outside.clone().into(),
            "--out-dir".into(),
            parent.join("expanded").into(),
        ],
        vec![
            "-o".into(),
            outside.clone().into(),
            "--out-dir".into(),
            parent.clone().into(),
        ],
    ];
    let before = PackTree::from_dir(&parent).unwrap();
    for args in cases {
        bin()
            .arg("build")
            .arg(&parent)
            .args(&args)
            .assert()
            .code(1)
            .stderr(predicate::str::contains("inside the source directory"));
        assert!(!outside.exists(), "{args:?}");
        assert_eq!(PackTree::from_dir(&parent).unwrap(), before, "{args:?}");
        assert!(!parent.join("expanded").exists());
        assert!(!parent.join("new").exists());
    }
}

#[test]
fn outputs_beside_src_are_allowed() {
    let (t, parent) = fixture(CHAIN, PLAIN);
    // `parent2` shares a string prefix with `parent` but is not inside it.
    let sib = t.path().join("parent2");
    fs::create_dir_all(&sib).unwrap();
    bin()
        .arg("build")
        .arg(&parent)
        .arg("-o")
        .arg(sib.join("out.crbl"))
        .arg("--out-dir")
        .arg(t.path().join("parent-expanded"))
        .assert()
        .success();
    assert!(sib.join("out.crbl").exists());
}

#[test]
fn build_with_url_dep_uses_cache_env() {
    let t = tempfile::tempdir().unwrap();
    let bytes = common::leaf_crbl();
    let h = common::sha(&bytes);
    let stub = common::Stub::start();
    stub.route("/leaf.crbl", 200, bytes);
    let src = t.path().join("p");
    common::parent(
        &src,
        &common::url_manifest("leaf", &stub.url("/leaf.crbl"), &h),
    );
    let cache = t.path().join("cache");
    let out = t.path().join("out.crbl");
    bin()
        .env("CRBL_PACKER_CACHE", &cache)
        .args(["build", src.to_str().unwrap(), "-o", out.to_str().unwrap()])
        .assert()
        .success();
    assert!(cache.join("sha256").join(format!("{h}.crbl")).is_file());
    assert!(out.is_file());
}
