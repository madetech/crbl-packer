use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use predicates::prelude::*;

fn pack(root: &Path, dir: &str) {
    let d = root.join(dir);
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join("package.json"), r#"{"name":"x"}"#).unwrap();
}

fn init(root: &Path, args: &[&str]) -> assert_cmd::assert::Assert {
    Command::cargo_bin("crbl-packer")
        .unwrap()
        .current_dir(root)
        .arg("init")
        .args(args)
        .assert()
}

/// Sorted recursive listing of every file under `dir` with its bytes.
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    fn walk(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p, out);
            } else {
                let bytes = fs::read(&p).unwrap();
                out.push((p, bytes));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, &mut out);
    out.sort();
    out
}

fn manifest(root: &Path) -> String {
    fs::read_to_string(root.join("crbl-packer.yml")).unwrap()
}

#[test]
fn init_adopts_src() {
    let t = tempfile::tempdir().unwrap();
    pack(t.path(), "src/a");
    pack(t.path(), "src/b");
    let before = snapshot(&t.path().join("src"));
    init(t.path(), &[])
        .success()
        .stdout("initialised workspace (packs: src, 2 packs: a, b)\n");
    assert_eq!(manifest(t.path()), "workspace:\n  packs: src\n");
    assert_eq!(
        fs::read_to_string(t.path().join(".gitignore")).unwrap(),
        "dist/\n"
    );
    assert_eq!(before, snapshot(&t.path().join("src")));
}

#[test]
fn init_default_packs_dir_exists() {
    let t = tempfile::tempdir().unwrap();
    pack(t.path(), "packs/a");
    init(t.path(), &[]).success();
    assert_eq!(manifest(t.path()), "workspace: {}\n");
}

#[test]
fn init_empty_repo_creates_packs() {
    let t = tempfile::tempdir().unwrap();
    init(t.path(), &[])
        .success()
        .stdout(predicate::str::contains("0 packs"));
    assert!(t.path().join("packs").is_dir());
    assert_eq!(manifest(t.path()), "workspace: {}\n");
}

#[test]
fn init_ambiguous() {
    let t = tempfile::tempdir().unwrap();
    pack(t.path(), "src/a");
    pack(t.path(), "more/b");
    init(t.path(), &[]).code(1).stderr(predicate::str::contains(
        "several directories hold packs (more, src); pass --packs <dir>",
    ));
    assert!(!t.path().join("crbl-packer.yml").exists());
    assert!(!t.path().join(".gitignore").exists());
    assert!(!t.path().join("packs").exists());
}

#[test]
fn init_packs_flag() {
    let t = tempfile::tempdir().unwrap();
    pack(t.path(), "src/a");
    pack(t.path(), "more/b");
    init(t.path(), &["--packs", "more"]).success();
    assert_eq!(manifest(t.path()), "workspace:\n  packs: more\n");
}

#[test]
fn init_packs_flag_missing_dir() {
    let t = tempfile::tempdir().unwrap();
    init(t.path(), &["--packs", "nope"]).code(1);
    assert!(!t.path().join("crbl-packer.yml").exists());
    assert!(!t.path().join(".gitignore").exists());
}

#[test]
fn init_twice() {
    let t = tempfile::tempdir().unwrap();
    pack(t.path(), "src/a");
    init(t.path(), &[]).success();
    let before = snapshot(t.path());
    init(t.path(), &[])
        .success()
        .stdout("already initialised (packs: src)\n");
    assert_eq!(before, snapshot(t.path()));
}

#[test]
fn init_in_pack_dir() {
    let t = tempfile::tempdir().unwrap();
    fs::write(t.path().join("crbl-packer.yml"), "deps: {}\n").unwrap();
    init(t.path(), &[])
        .code(1)
        .stderr(predicate::str::contains("pack manifest"));
    assert_eq!(manifest(t.path()), "deps: {}\n");
    assert!(!t.path().join(".gitignore").exists());
}

#[test]
fn init_gitignore_variants() {
    let t = tempfile::tempdir().unwrap();
    pack(t.path(), "packs/a");
    fs::write(t.path().join(".gitignore"), "target\n/dist\n").unwrap();
    init(t.path(), &[]).success();
    assert_eq!(
        fs::read_to_string(t.path().join(".gitignore")).unwrap(),
        "target\n/dist\n"
    );

    let t = tempfile::tempdir().unwrap();
    pack(t.path(), "packs/a");
    fs::write(t.path().join(".gitignore"), "target\nnode_modules").unwrap();
    init(t.path(), &[]).success();
    assert_eq!(
        fs::read_to_string(t.path().join(".gitignore")).unwrap(),
        "target\nnode_modules\ndist/\n"
    );
}

#[test]
fn init_ignores_dist_and_dot_dirs() {
    let t = tempfile::tempdir().unwrap();
    pack(t.path(), "dist/x");
    pack(t.path(), ".git/y");
    pack(t.path(), "src/a");
    init(t.path(), &[]).success();
    assert_eq!(manifest(t.path()), "workspace:\n  packs: src\n");
}

#[test]
fn init_ignores_node_modules_and_target() {
    let t = tempfile::tempdir().unwrap();
    pack(t.path(), "src/a");
    pack(t.path(), "node_modules/x");
    pack(t.path(), "target/y");
    init(t.path(), &[]).success();
    assert_eq!(manifest(t.path()), "workspace:\n  packs: src\n");
}

#[test]
fn init_unwritable_gitignore_leaves_nothing() {
    let t = tempfile::tempdir().unwrap();
    fs::create_dir(t.path().join(".gitignore")).unwrap();
    init(t.path(), &[]).code(1);
    assert!(!t.path().join("crbl-packer.yml").exists());
    assert!(!t.path().join("packs").exists());
}
