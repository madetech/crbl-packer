mod common;

use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use common::{Stub, leaf_crbl};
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
fn init_in_member_without_manifest() {
    let t = tempfile::tempdir().unwrap();
    pack(t.path(), "packs/a");
    let member = t.path().join("packs/a");
    let before = snapshot(t.path());
    init(&member, &[]).code(1).stdout("").stderr(
        "error: this directory is a pack (package.json); run init at the repository root\n",
    );
    assert_eq!(before, snapshot(t.path()));
}

#[test]
fn init_inside_workspace() {
    let t = tempfile::tempdir().unwrap();
    pack(t.path(), "src/a");
    init(t.path(), &[]).success();
    let before = snapshot(t.path());
    init(&t.path().join("src"), &[])
        .code(1)
        .stdout("")
        .stderr(format!(
            "error: already inside the workspace at {}\n",
            t.path().canonicalize().unwrap().display()
        ));
    assert_eq!(before, snapshot(t.path()));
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

// ---- build / check ----

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dest = to.join(e.file_name());
        if e.path().is_dir() {
            copy_dir(&e.path(), &dest);
        } else {
            fs::copy(e.path(), dest).unwrap();
        }
    }
}

/// A member `src/<name>` copied from the leaf-basic fixture, `package.json` name = `name`.
fn member(root: &Path, name: &str) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/packs/leaf-basic");
    let dir = root.join("src").join(name);
    copy_dir(&fixture, &dir);
    fs::write(
        dir.join("package.json"),
        format!(r#"{{"name":"{name}","version":"0.1.0"}}"#),
    )
    .unwrap();
}

fn break_member(root: &Path, name: &str) {
    fs::write(
        root.join("src").join(name).join("default/pipelines/route.yml"),
        "id: default\nroutes:\n  - id: r\n    name: r\n    filter: 'true'\n    pipeline: \"@nope/x\"\n    final: true\n",
    )
    .unwrap();
}

fn ws(names: &[&str]) -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    fs::write(
        t.path().join("crbl-packer.yml"),
        "workspace:\n  packs: src\n",
    )
    .unwrap();
    fs::create_dir_all(t.path().join("src")).unwrap();
    for n in names {
        member(t.path(), n);
    }
    t
}

fn cli(cwd: &Path, args: &[&str]) -> assert_cmd::assert::Assert {
    Command::cargo_bin("crbl-packer")
        .unwrap()
        .current_dir(cwd)
        .args(args)
        .assert()
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    v.sort();
    v
}

#[test]
fn build_all_writes_dist() {
    let t = ws(&["a", "b"]);
    cli(t.path(), &["build"])
        .success()
        .stdout("wrote dist/a.crbl\nwrote dist/b.crbl\n");
    for m in ["a", "b"] {
        let single = t.path().join(format!("single-{m}.crbl"));
        cli(
            t.path(),
            &["build", &format!("src/{m}"), "-o", single.to_str().unwrap()],
        )
        .success();
        assert_eq!(
            fs::read(t.path().join(format!("dist/{m}.crbl"))).unwrap(),
            fs::read(single).unwrap()
        );
    }
}

#[test]
fn build_from_inside_member_builds_all() {
    let t = ws(&["a", "b"]);
    cli(&t.path().join("src/a/default"), &["build"]).success();
    assert_eq!(names_in(&t.path().join("dist")), ["a.crbl", "b.crbl"]);
}

#[test]
fn build_pack_flag_builds_one() {
    let t = ws(&["a", "b"]);
    cli(t.path(), &["build", "--pack", "a"])
        .success()
        .stdout("wrote dist/a.crbl\n");
    assert_eq!(names_in(&t.path().join("dist")), ["a.crbl"]);
}

#[test]
fn build_error_leaves_dist_untouched() {
    let t = ws(&["a", "b"]);
    break_member(t.path(), "b");
    fs::create_dir(t.path().join("dist")).unwrap();
    fs::write(t.path().join("dist/a.crbl"), "old").unwrap();
    cli(t.path(), &["build"])
        .code(1)
        .stderr(predicate::str::contains(
            "error[unknown-alias] src/b/default/pipelines/route.yml:",
        ));
    assert_eq!(fs::read(t.path().join("dist/a.crbl")).unwrap(), b"old");
    assert_eq!(names_in(&t.path().join("dist")), ["a.crbl"]);
}

#[test]
fn build_prunes_stale_crbl_only() {
    let t = ws(&["a"]);
    let dist = t.path().join("dist");
    fs::create_dir_all(dist.join("sub")).unwrap();
    fs::write(dist.join("gone.crbl"), "x").unwrap();
    fs::write(dist.join("notes.txt"), "x").unwrap();
    fs::write(dist.join("sub/x.crbl"), "x").unwrap();
    cli(t.path(), &["build"]).success();
    assert_eq!(names_in(&dist), ["a.crbl", "notes.txt", "sub"]);
    assert!(dist.join("sub/x.crbl").exists());
}

#[test]
fn build_keeps_output_whose_name_differs_only_in_case() {
    let t = ws(&["a"]);
    let dist = t.path().join("dist");
    fs::create_dir(&dist).unwrap();
    fs::write(dist.join("A.crbl"), "old").unwrap();
    cli(t.path(), &["build"])
        .success()
        .stdout("wrote dist/a.crbl\n");
    let single = t.path().join("single.crbl");
    cli(
        t.path(),
        &["build", "src/a", "-o", single.to_str().unwrap()],
    )
    .success();
    // Case-insensitive FS: one file, either spelling. Case-sensitive FS: `A.crbl` is a
    // different file and is pruned.
    let names = names_in(&dist);
    let found: Vec<&String> = names
        .iter()
        .filter(|n| n.eq_ignore_ascii_case("a.crbl"))
        .collect();
    assert_eq!(found.len(), 1, "{names:?}");
    assert_eq!(
        fs::read(dist.join(found[0])).unwrap(),
        fs::read(single).unwrap()
    );
}

#[cfg(unix)]
#[test]
fn build_refuses_symlinked_dist() {
    let t = ws(&["a"]);
    let elsewhere = tempfile::tempdir().unwrap();
    fs::write(elsewhere.path().join("other.crbl"), "x").unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), t.path().join("dist")).unwrap();
    for args in [&["build"][..], &["build", "--pack", "a"][..]] {
        cli(t.path(), args).code(1).stdout("").stderr(
            "error: dist/ is a symlink; crbl-packer owns dist/ and will not write through it\n",
        );
    }
    assert_eq!(names_in(elsewhere.path()), ["other.crbl"]);
}

#[test]
fn build_directory_at_target_writes_nothing() {
    let t = ws(&["a", "b"]);
    let dist = t.path().join("dist");
    fs::create_dir_all(dist.join("b.crbl")).unwrap();
    fs::write(dist.join("gone.crbl"), "x").unwrap();
    cli(t.path(), &["build"])
        .code(1)
        .stdout("")
        .stderr("error: dist/b.crbl exists but is not a regular file; remove it and build again\n");
    assert_eq!(names_in(&dist), ["b.crbl", "gone.crbl"]);
    assert!(names_in(&dist.join("b.crbl")).is_empty());
}

#[test]
fn build_pack_flag_no_prune() {
    let t = ws(&["a"]);
    let dist = t.path().join("dist");
    fs::create_dir(&dist).unwrap();
    fs::write(dist.join("gone.crbl"), "x").unwrap();
    cli(t.path(), &["build", "--pack", "a"]).success();
    assert_eq!(names_in(&dist), ["a.crbl", "gone.crbl"]);
}

#[test]
fn build_zero_members() {
    let t = ws(&[]);
    fs::create_dir(t.path().join("dist")).unwrap();
    fs::write(t.path().join("dist/gone.crbl"), "x").unwrap();
    cli(t.path(), &["build"])
        .success()
        .stdout("no packs in src/\n");
    assert!(!t.path().join("dist/gone.crbl").exists());
}

#[test]
fn build_name_mismatch_warns() {
    let t = ws(&["a"]);
    fs::write(t.path().join("src/a/package.json"), r#"{"name":"alpha"}"#).unwrap();
    cli(t.path(), &["build"])
        .success()
        .stderr(predicate::str::contains(
            "warning[pack-name-mismatch] src/a/package.json: package.json name 'alpha' differs from directory name 'a'",
        ));
    assert!(t.path().join("dist/a.crbl").exists());

    let t = ws(&["a"]);
    fs::write(t.path().join("src/a/package.json"), r#"{"name":"alpha"}"#).unwrap();
    cli(t.path(), &["build", "--deny-warnings"]).code(1);
    assert!(!t.path().join("dist").exists());
}

#[test]
fn check_all_writes_nothing() {
    let t = ws(&["a", "b"]);
    cli(t.path(), &["check"]).success();
    assert!(!t.path().join("dist").exists());
    break_member(t.path(), "b");
    cli(t.path(), &["check"]).code(1);
    assert!(!t.path().join("dist").exists());
}

#[test]
fn build_outside_workspace() {
    let t = tempfile::tempdir().unwrap();
    cli(t.path(), &["build"])
        .code(1)
        .stderr(predicate::str::contains("run crbl-packer init"));
}

#[test]
fn usage_errors() {
    let t = ws(&["a"]);
    cli(t.path(), &["build", "src/a"]).code(2);
    cli(t.path(), &["build", "-o", "x"]).code(2);
    cli(t.path(), &["build", "src/a", "-o", "x", "--pack", "a"]).code(2);
}

#[cfg(unix)]
#[test]
fn build_dist_mode_matches_single_pack() {
    use std::os::unix::fs::PermissionsExt;
    let t = ws(&["a"]);
    cli(t.path(), &["build"]).success();
    cli(t.path(), &["build", "src/a", "-o", "single.crbl"]).success();
    let mode = |p: &str| fs::metadata(t.path().join(p)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode("dist/a.crbl"), mode("single.crbl"));
}

fn run_in(root: &Path, args: &[&str]) -> assert_cmd::assert::Assert {
    Command::cargo_bin("crbl-packer")
        .unwrap()
        .current_dir(root)
        .args(args)
        .assert()
}

fn src_workspace() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    fs::write(
        t.path().join("crbl-packer.yml"),
        "workspace:\n  packs: src\n",
    )
    .unwrap();
    t
}

#[test]
fn new_creates_pack() {
    let t = src_workspace();
    run_in(t.path(), &["new", "fw"])
        .success()
        .stdout("created src/fw\n");
    assert_eq!(
        fs::read_to_string(t.path().join("src/fw/package.json")).unwrap(),
        "{\"name\": \"fw\", \"version\": \"0.1.0\", \"displayName\": \"fw\", \"description\": \"\"}\n"
    );
    assert_eq!(
        fs::read_to_string(t.path().join("src/fw/default/pipelines/route.yml")).unwrap(),
        "id: default\nroutes: []\n"
    );
    run_in(t.path(), &["check"]).success().stderr("");
}

#[test]
fn new_rejects_bad_name() {
    for bad in ["Fw", "a__b", "-a"] {
        let t = src_workspace();
        run_in(t.path(), &["new", "--", bad])
            .code(1)
            .stderr(predicate::str::contains("invalid pack name"));
        assert!(!t.path().join("src").exists());
    }
}

#[test]
fn new_with_dash_without_terminal_keeps_name_and_hints() {
    let t = src_workspace();
    run_in(t.path(), &["new", "acme-dns"])
        .success()
        .stdout("created src/acme-dns\n")
        .stderr(predicate::str::contains("acme_dns"));
    assert!(t.path().join("src/acme-dns/package.json").is_file());
}

#[test]
fn new_rejects_existing() {
    let t = src_workspace();
    pack(t.path(), "src/fw");
    let before = snapshot(&t.path().join("src"));
    run_in(t.path(), &["new", "fw"])
        .code(1)
        .stderr(predicate::str::contains("already exists"));
    assert_eq!(before, snapshot(&t.path().join("src")));
}

// ---- add / remove ----

/// A stub serving one release `tag` of o/r with a single leaf .crbl asset, at the
/// route for `route_path`.
fn release_stub(route_path: &str, tag: &str) -> Stub {
    let stub = Stub::start();
    stub.route("/dl/p.crbl", 200, leaf_crbl());
    stub.route(
        route_path,
        200,
        format!(
            r#"{{"tag_name":"{tag}","assets":[{{"name":"p.crbl","browser_download_url":"{}","digest":null}}]}}"#,
            stub.url("/dl/p.crbl")
        ),
    );
    stub
}

fn add_cmd(cwd: &Path, stub: &Stub, cache: &Path, args: &[&str]) -> assert_cmd::assert::Assert {
    Command::cargo_bin("crbl-packer")
        .unwrap()
        .current_dir(cwd)
        .env("CRBL_PACKER_GITHUB_API", &stub.base)
        .env("CRBL_PACKER_CACHE", cache)
        .env_remove("GITHUB_TOKEN")
        .args(args)
        .assert()
}

#[test]
fn add_with_tag_in_member() {
    let t = ws(&["a", "b"]);
    let cache = tempfile::tempdir().unwrap();
    let stub = release_stub("/repos/o/r/releases/tags/v1.0.0", "v1.0.0");
    add_cmd(
        &t.path().join("src/a"),
        &stub,
        cache.path(),
        &["add", "gh", "o/r@v1.0.0"],
    )
    .success()
    .stdout(predicate::str::contains(
        "installed gh: o/r@v1.0.0 p.crbl sha256:",
    ));
    let m = fs::read_to_string(t.path().join("src/a/crbl-packer.yml")).unwrap();
    assert!(
        m.contains("gh:") && m.contains("url: ") && m.contains("sha256: "),
        "{m}"
    );
    assert!(!t.path().join("src/b/crbl-packer.yml").exists());
}

#[test]
fn add_latest() {
    let t = ws(&["a"]);
    let cache = tempfile::tempdir().unwrap();
    let stub = release_stub("/repos/o/r/releases/latest", "v2.0.0");
    add_cmd(t.path(), &stub, cache.path(), &["add", "gh", "o/r"])
        .success()
        .stdout(predicate::str::contains(
            "installed gh: o/r@v2.0.0 p.crbl sha256:",
        ));
}

#[test]
fn add_latest_none() {
    let t = ws(&["a"]);
    let cache = tempfile::tempdir().unwrap();
    let stub = Stub::start();
    add_cmd(t.path(), &stub, cache.path(), &["add", "gh", "o/r"])
        .code(1)
        .stderr(predicate::str::contains("no releases in o/r"));
    assert!(!t.path().join("src/a/crbl-packer.yml").exists());
}

#[test]
fn add_single_member_fallback() {
    let t = ws(&["a"]);
    let cache = tempfile::tempdir().unwrap();
    let stub = release_stub("/repos/o/r/releases/tags/v1", "v1");
    add_cmd(t.path(), &stub, cache.path(), &["add", "gh", "o/r@v1"]).success();
    assert!(t.path().join("src/a/crbl-packer.yml").exists());
}

#[test]
fn add_ambiguous_and_pack_flag() {
    let t = ws(&["a", "b"]);
    let cache = tempfile::tempdir().unwrap();
    let stub = release_stub("/repos/o/r/releases/tags/v1", "v1");
    add_cmd(t.path(), &stub, cache.path(), &["add", "gh", "o/r@v1"])
        .code(1)
        .stderr(
            predicate::str::contains("more than one pack").and(predicate::str::contains("a, b")),
        );
    add_cmd(
        t.path(),
        &stub,
        cache.path(),
        &["add", "gh", "o/r@v1", "--pack", "b"],
    )
    .success();
    assert!(t.path().join("src/b/crbl-packer.yml").exists());
    assert!(!t.path().join("src/a/crbl-packer.yml").exists());
}

#[test]
fn remove_entry() {
    let t = ws(&["a"]);
    fs::write(
        t.path().join("src/a/crbl-packer.yml"),
        "deps:\n  gh:\n    path: ../x\n  keep:\n    path: ../y\n",
    )
    .unwrap();
    cli(&t.path().join("src/a"), &["remove", "gh"])
        .success()
        .stdout("removed gh from a\n");
    assert_eq!(
        fs::read_to_string(t.path().join("src/a/crbl-packer.yml")).unwrap(),
        "deps:\n  keep:\n    path: ../y\n"
    );
}

#[test]
fn remove_unknown() {
    let t = ws(&["a"]);
    let text = "deps:\n  keep:\n    path: ../y\n";
    fs::write(t.path().join("src/a/crbl-packer.yml"), text).unwrap();
    cli(t.path(), &["remove", "gh"])
        .code(1)
        .stderr(predicate::str::contains("no dependency named gh"));
    assert_eq!(
        fs::read_to_string(t.path().join("src/a/crbl-packer.yml")).unwrap(),
        text
    );
}

#[test]
fn remove_no_manifest() {
    let t = ws(&["a"]);
    cli(t.path(), &["remove", "gh"])
        .code(1)
        .stderr(predicate::str::contains("a has no crbl-packer.yml"));
}

#[test]
fn install_hidden_but_working() {
    let t = tempfile::tempdir().unwrap();
    cli(t.path(), &["--help"])
        .success()
        .stdout(predicate::str::contains("install").not());
    let src = t.path().join("p");
    fs::create_dir_all(&src).unwrap();
    let cache = tempfile::tempdir().unwrap();
    let stub = release_stub("/repos/o/r/releases/tags/t", "t");
    add_cmd(
        t.path(),
        &stub,
        cache.path(),
        &["install", "gh", "o/r@t", src.to_str().unwrap()],
    )
    .success()
    .stdout(predicate::str::contains("installed gh: o/r@t "));
}

// ---- upgrade ----

fn pin_manifest(stub: &Stub, repo: &str, tag: &str, asset: &str) -> String {
    common::url_manifest(
        "gh",
        &stub.url(&format!("/{repo}/releases/download/{tag}/{asset}")),
        &common::sha(b"old"),
    )
}

/// Serves `/repos/<repo>/releases` listing `tags`; each release has asset `p-<ver>.crbl`
/// (ver = tag minus a leading `v`) pointing at the leaf .crbl.
fn list_route(stub: &Stub, repo: &str, tags: &[&str]) {
    stub.route("/dl/p.crbl", 200, leaf_crbl());
    let items: Vec<String> = tags
        .iter()
        .map(|t| {
            format!(
                r#"{{"tag_name":"{t}","assets":[{{"name":"p-{}.crbl","browser_download_url":"{}","digest":null}}]}}"#,
                t.trim_start_matches('v'),
                stub.url("/dl/p.crbl")
            )
        })
        .collect();
    stub.route(
        &format!("/repos/{repo}/releases?per_page=100"),
        200,
        format!("[{}]", items.join(",")),
    );
}

fn set_manifest(root: &Path, pack: &str, text: &str) {
    fs::write(root.join("src").join(pack).join("crbl-packer.yml"), text).unwrap();
}

fn pack_manifest(root: &Path, pack: &str) -> String {
    fs::read_to_string(root.join("src").join(pack).join("crbl-packer.yml")).unwrap()
}

#[test]
fn upgrade_moves_to_newer() {
    let t = ws(&["a"]);
    let cache = tempfile::tempdir().unwrap();
    let stub = Stub::start();
    list_route(&stub, "o/r", &["v1.0.0", "v1.1.0"]);
    set_manifest(
        t.path(),
        "a",
        &pin_manifest(&stub, "o/r", "v1.0.0", "p-1.0.0.crbl"),
    );
    add_cmd(t.path(), &stub, cache.path(), &["upgrade"])
        .success()
        .stdout(
            predicate::str::ends_with("upgraded a/gh: v1.0.0 -> v1.1.0\n")
                .and(predicate::str::contains("installed").not()),
        );
    let m = pack_manifest(t.path(), "a");
    assert!(m.contains(&stub.url("/dl/p.crbl")), "{m}");
    assert!(!m.contains(&common::sha(b"old")), "{m}");
    assert!(m.contains(&common::sha(&leaf_crbl())), "{m}");
}

#[test]
fn upgrade_up_to_date() {
    let t = ws(&["a"]);
    let cache = tempfile::tempdir().unwrap();
    let stub = Stub::start();
    list_route(&stub, "o/r", &["v1.0.0"]);
    let text = pin_manifest(&stub, "o/r", "v1.0.0", "p-1.0.0.crbl");
    set_manifest(t.path(), "a", &text);
    add_cmd(t.path(), &stub, cache.path(), &["upgrade"])
        .success()
        .stdout("a/gh: up to date (v1.0.0)\n");
    assert_eq!(pack_manifest(t.path(), "a"), text);
}

#[test]
fn upgrade_skips_non_github_url() {
    let t = ws(&["a"]);
    let cache = tempfile::tempdir().unwrap();
    let stub = Stub::start();
    let text = common::url_manifest("gh", &stub.url("/some/where/p.crbl"), &common::sha(b"old"));
    set_manifest(t.path(), "a", &text);
    add_cmd(t.path(), &stub, cache.path(), &["upgrade"])
        .success()
        .stdout("note: a/gh is not a GitHub release, skipped\n");
    assert_eq!(pack_manifest(t.path(), "a"), text);
}

#[test]
fn upgrade_unversioned_tag() {
    let t = ws(&["a"]);
    let cache = tempfile::tempdir().unwrap();
    let stub = Stub::start();
    let text = pin_manifest(&stub, "o/r", "latest", "p.crbl");
    set_manifest(t.path(), "a", &text);
    add_cmd(t.path(), &stub, cache.path(), &["upgrade"])
        .success()
        .stdout("note: a/gh: tag latest has no version, skipped\n");
    assert_eq!(pack_manifest(t.path(), "a"), text);
}

#[test]
fn upgrade_alias_across_packs() {
    let t = ws(&["a", "b"]);
    let cache = tempfile::tempdir().unwrap();
    let stub = Stub::start();
    list_route(&stub, "o/r", &["v1.0.0", "v1.1.0"]);
    set_manifest(
        t.path(),
        "a",
        &pin_manifest(&stub, "o/r", "v1.0.0", "p-1.0.0.crbl"),
    );
    let other = "deps:\n  other:\n    path: ../x\n";
    set_manifest(t.path(), "b", other);
    add_cmd(t.path(), &stub, cache.path(), &["upgrade", "gh"])
        .success()
        .stdout(
            predicate::str::ends_with("upgraded a/gh: v1.0.0 -> v1.1.0\n")
                .and(predicate::str::contains("installed").not()),
        );
    assert_eq!(pack_manifest(t.path(), "b"), other);
    add_cmd(t.path(), &stub, cache.path(), &["upgrade", "zz"])
        .code(1)
        .stderr(predicate::str::contains(
            "error: no pack has a dependency named zz",
        ));
}

#[test]
fn upgrade_one_failure_continues() {
    let t = ws(&["a", "b"]);
    let cache = tempfile::tempdir().unwrap();
    let stub = Stub::start();
    stub.route("/repos/o/bad/releases?per_page=100", 500, "boom");
    list_route(&stub, "o/r", &["v1.0.0", "v1.1.0"]);
    let a = pin_manifest(&stub, "o/bad", "v1.0.0", "p-1.0.0.crbl");
    set_manifest(t.path(), "a", &a);
    set_manifest(
        t.path(),
        "b",
        &pin_manifest(&stub, "o/r", "v1.0.0", "p-1.0.0.crbl"),
    );
    add_cmd(t.path(), &stub, cache.path(), &["upgrade"])
        .code(1)
        .stdout(
            predicate::str::ends_with("upgraded b/gh: v1.0.0 -> v1.1.0\n")
                .and(predicate::str::contains("installed").not()),
        )
        .stderr(predicate::str::contains("error: a/gh: "));
    assert_eq!(pack_manifest(t.path(), "a"), a);
    assert!(!pack_manifest(t.path(), "b").contains(&common::sha(b"old")));
}

#[test]
fn upgrade_scopes_to_member_cwd_and_pack_flag() {
    let t = ws(&["a", "b"]);
    let cache = tempfile::tempdir().unwrap();
    let stub = Stub::start();
    list_route(&stub, "o/r", &["v1.0.0", "v1.1.0"]);
    let old = pin_manifest(&stub, "o/r", "v1.0.0", "p-1.0.0.crbl");
    set_manifest(t.path(), "a", &old);
    set_manifest(t.path(), "b", &old);
    add_cmd(&t.path().join("src/a"), &stub, cache.path(), &["upgrade"]).success();
    assert_eq!(pack_manifest(t.path(), "b"), old);
    assert_ne!(pack_manifest(t.path(), "a"), old);
    add_cmd(t.path(), &stub, cache.path(), &["upgrade", "--pack", "b"]).success();
    assert_ne!(pack_manifest(t.path(), "b"), old);
}

#[test]
fn upgrade_several_assets_names_the_add_command() {
    let t = ws(&["a"]);
    let cache = tempfile::tempdir().unwrap();
    let stub = Stub::start();
    let asset = |n: &str| {
        format!(
            r#"{{"name":"{n}","browser_download_url":"{}","digest":null}}"#,
            stub.url("/dl/p.crbl")
        )
    };
    stub.route(
        "/repos/o/r/releases?per_page=100",
        200,
        format!(
            r#"[{{"tag_name":"v1.1.0","assets":[{},{}]}}]"#,
            asset("x.crbl"),
            asset("y.crbl")
        ),
    );
    let text = pin_manifest(&stub, "o/r", "v1.0.0", "p.crbl");
    set_manifest(t.path(), "a", &text);
    add_cmd(t.path(), &stub, cache.path(), &["upgrade"])
        .code(1)
        .stdout("")
        .stderr(
            "error: a/gh: release v1.1.0 has several .crbl assets (x.crbl, y.crbl); pin one with: crbl-packer add gh o/r@v1.1.0 --pack a --asset <name>\n",
        );
    assert_eq!(pack_manifest(t.path(), "a"), text);
}

#[test]
fn upgrade_bad_manifest_reports_and_continues() {
    let t = ws(&["a", "b"]);
    let cache = tempfile::tempdir().unwrap();
    let stub = Stub::start();
    list_route(&stub, "o/r", &["v1.0.0", "v1.1.0"]);
    set_manifest(t.path(), "a", "deps: [\n");
    set_manifest(
        t.path(),
        "b",
        &pin_manifest(&stub, "o/r", "v1.0.0", "p-1.0.0.crbl"),
    );
    add_cmd(t.path(), &stub, cache.path(), &["upgrade"])
        .code(1)
        .stdout(
            predicate::str::ends_with("upgraded b/gh: v1.0.0 -> v1.1.0\n")
                .and(predicate::str::contains("installed").not()),
        )
        .stderr(predicate::str::contains("error: a: "));
}

#[cfg(unix)]
#[test]
fn upgrade_unreadable_manifest_reports_and_continues() {
    let t = ws(&["a", "b"]);
    let cache = tempfile::tempdir().unwrap();
    let stub = Stub::start();
    list_route(&stub, "o/r", &["v1.0.0", "v1.1.0"]);
    fs::create_dir(t.path().join("src/a/crbl-packer.yml")).unwrap();
    set_manifest(
        t.path(),
        "b",
        &pin_manifest(&stub, "o/r", "v1.0.0", "p-1.0.0.crbl"),
    );
    add_cmd(t.path(), &stub, cache.path(), &["upgrade"])
        .code(1)
        .stdout(predicate::str::ends_with(
            "upgraded b/gh: v1.0.0 -> v1.1.0\n",
        ))
        .stderr(predicate::str::starts_with(
            "error: a: reading crbl-packer.yml: ",
        ));
}

#[test]
fn upgrade_alias_that_is_a_path_dep_is_not_an_error() {
    let t = ws(&["a"]);
    let cache = tempfile::tempdir().unwrap();
    let stub = Stub::start();
    let text = "deps:\n  other:\n    path: ../x\n";
    set_manifest(t.path(), "a", text);
    add_cmd(t.path(), &stub, cache.path(), &["upgrade", "other"])
        .success()
        .stdout("")
        .stderr("");
    assert_eq!(pack_manifest(t.path(), "a"), text);
}

// ---- realias ----

/// `src/common` (leaf fixture) and `src/app`, which depends on it as `my-leaf` and refers to it
/// in every supported way.
fn realias_ws() -> tempfile::TempDir {
    let t = ws(&["common"]);
    let app = t.path().join("src/app");
    fs::create_dir_all(app.join("default/pipelines/main")).unwrap();
    fs::write(
        app.join("package.json"),
        r#"{"name":"app","version":"0.1.0"}"#,
    )
    .unwrap();
    fs::write(
        app.join("crbl-packer.yml"),
        "deps:\n  my-leaf: # the leaf\n    path: ../common\n",
    )
    .unwrap();
    fs::write(
        app.join("default/pipelines/route.yml"),
        "id: default\nroutes:\n  - id: r\n    name: r\n    filter: 'true'\n    pipeline: \"@my-leaf/tag\"\n    final: true\n",
    )
    .unwrap();
    fs::write(
        app.join("default/pipelines/main/conf.yml"),
        "# keep this comment\nfunctions:\n  - id: chain\n    conf:\n      processor: \"@my-leaf/normalize\"\n  - id: lookup\n    conf:\n      file: \"@my-leaf/hosts.csv\"\n      inFields: [{eventField: host}]\n  - id: \"@include\"\n    conf:\n      from: my-leaf\n      pipeline: tag\n  - id: eval\n    description: reads my-leaf__env_tag\n    filter: \"C.vars['my-leaf__env_tag'] == 'prod'\"\n    conf:\n      add:\n        - name: e\n          value: \"C.vars['my-leaf__env_tag']\"\n",
    )
    .unwrap();
    t
}

fn tree_text(dir: &Path) -> String {
    snapshot(dir)
        .into_iter()
        .map(|(_, b)| String::from_utf8_lossy(&b).into_owned())
        .collect()
}

#[test]
fn realias_rewrites_manifest_and_every_reference() {
    let t = realias_ws();
    let app = t.path().join("src/app");
    cli(t.path(), &["check", "--pack", "app"]).success();
    cli(
        t.path(),
        &["realias", "my-leaf", "my_leaf", "--pack", "app"],
    )
    .success()
    .stdout(predicate::str::contains(
        "realiased my-leaf to my_leaf in app",
    ));
    assert_eq!(
        fs::read_to_string(app.join("crbl-packer.yml")).unwrap(),
        "deps:\n  my_leaf: # the leaf\n    path: ../common\n"
    );
    let conf = fs::read_to_string(app.join("default/pipelines/main/conf.yml")).unwrap();
    assert!(conf.starts_with("# keep this comment\n"), "{conf}");
    assert!(conf.contains("from: my_leaf\n"), "{conf}");
    assert!(conf.contains("C.vars['my_leaf__env_tag']"), "{conf}");
    assert!(!tree_text(&app).contains("my-leaf"), "{}", tree_text(&app));
    cli(t.path(), &["check", "--pack", "app"])
        .success()
        .stderr("");
}

#[test]
fn realias_refuses_what_it_cannot_rewrite_and_writes_nothing() {
    let t = realias_ws();
    let app = t.path().join("src/app");
    // A block scalar: the alias is not on the `from:` line.
    fs::write(
        app.join("default/pipelines/main/conf.yml"),
        "functions:\n  - id: \"@include\"\n    conf:\n      from: >-\n        my-leaf\n      pipeline: tag\n",
    )
    .unwrap();
    let before = snapshot(&app);
    cli(
        t.path(),
        &["realias", "my-leaf", "my_leaf", "--pack", "app"],
    )
    .code(1)
    .stderr(predicate::str::contains("default/pipelines/main/conf.yml"));
    assert_eq!(before, snapshot(&app));
}

#[test]
fn realias_unknown_alias() {
    let t = realias_ws();
    cli(t.path(), &["realias", "nope", "x", "--pack", "app"])
        .code(1)
        .stderr(predicate::str::contains("no dependency named nope"));
}

// ---- rename ----

/// `src/common` and `src/app`, which depends on it by path.
fn rename_ws() -> tempfile::TempDir {
    let t = ws(&["common", "app"]);
    fs::write(
        t.path().join("src/app/crbl-packer.yml"),
        "deps:\n  leaf: # shared code\n    path: ../common\n",
    )
    .unwrap();
    t
}

#[test]
fn rename_moves_pack_and_updates_package_json_and_path_deps() {
    let t = rename_ws();
    cli(t.path(), &["rename", "common", "shared"])
        .success()
        .stdout(predicate::str::contains("renamed common to shared"))
        .stdout(predicate::str::contains("src/app/crbl-packer.yml"))
        .stderr(predicate::str::contains("Cribl"));
    let src = t.path().join("src");
    assert!(!src.join("common").exists());
    assert_eq!(
        fs::read_to_string(src.join("shared/package.json")).unwrap(),
        r#"{"name":"shared","version":"0.1.0"}"#
    );
    assert_eq!(
        fs::read_to_string(src.join("app/crbl-packer.yml")).unwrap(),
        "deps:\n  leaf: # shared code\n    path: ../shared\n"
    );
    cli(t.path(), &["check"]).success().stderr("");
}

#[test]
fn rename_refuses_and_writes_nothing() {
    for (args, why) in [
        (["rename", "nope", "x"], "no pack named nope"),
        (["rename", "common", "app"], "already exists"),
        (["rename", "common", "Bad"], "invalid pack name"),
    ] {
        let t = rename_ws();
        let before = snapshot(&t.path().join("src"));
        cli(t.path(), &args)
            .code(1)
            .stderr(predicate::str::contains(why));
        assert_eq!(before, snapshot(&t.path().join("src")), "{args:?}");
    }
}
