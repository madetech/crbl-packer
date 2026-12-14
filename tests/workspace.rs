use std::fs;
use std::path::Path;

use crbl_packer::workspace::{Workspace, find, parse_root};

fn pack(dir: &Path, name: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("package.json"), format!(r#"{{"name":"{name}"}}"#)).unwrap();
}

fn root(packs: Option<&str>) -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    let text = match packs {
        Some(p) => format!("workspace:\n  packs: {p}\n"),
        None => "workspace: {}\n".to_string(),
    };
    fs::write(t.path().join("crbl-packer.yml"), text).unwrap();
    t
}

fn ws(t: &tempfile::TempDir) -> Workspace {
    find(t.path()).unwrap()
}

fn names(ws: &Workspace) -> Vec<String> {
    ws.members().unwrap().into_iter().map(|m| m.name).collect()
}

#[test]
fn parse_root_default() {
    assert_eq!(
        parse_root("workspace: {}\n").unwrap(),
        Some("packs".to_string())
    );
    assert_eq!(
        parse_root("workspace:\n").unwrap(),
        Some("packs".to_string())
    );
}

#[test]
fn parse_root_custom() {
    assert_eq!(
        parse_root("workspace:\n  packs: src\n").unwrap(),
        Some("src".to_string())
    );
}

#[test]
fn parse_root_not_workspace() {
    assert_eq!(parse_root("deps: {}\n").unwrap(), None);
}

#[test]
fn parse_root_rejects() {
    for bad in [
        "workspace: {}\ndeps: {}\n",
        "workspace:\n  foo: 1\n",
        "workspace:\n  packs: /abs\n",
        "workspace:\n  packs: ../x\n",
        "workspace:\n  packs: a/../x\n",
        "workspace:\n  packs: \"\"\n",
        "workspace: 3\n",
    ] {
        assert!(parse_root(bad).is_err(), "should reject {bad:?}");
    }
}

#[test]
fn find_walks_up_past_pack_manifests() {
    let t = root(Some("src"));
    let a = t.path().join("src/a");
    pack(&a, "a");
    fs::write(a.join("crbl-packer.yml"), "deps: {}\n").unwrap();
    let deep = a.join("default/pipelines");
    fs::create_dir_all(&deep).unwrap();
    let w = find(&deep).unwrap();
    assert_eq!(w.root, t.path().canonicalize().unwrap());
    assert_eq!(w.packs_rel, "src");
    assert_eq!(w.packs_dir(), w.root.join("src"));
    assert_eq!(w.dist_dir(), w.root.join("dist"));
}

#[test]
fn find_from_dist() {
    let t = root(None);
    let d = t.path().join("dist");
    fs::create_dir_all(&d).unwrap();
    assert!(find(&d).is_ok());
}

#[test]
fn find_none() {
    let t = tempfile::tempdir().unwrap();
    let e = find(t.path()).unwrap_err().to_string();
    assert!(e.contains("run crbl-packer init"), "{e}");
    assert!(e.contains("no crbl-packer workspace here"), "{e}");
}

#[test]
fn members_sorted_and_filtered() {
    let t = root(Some("src"));
    pack(&t.path().join("src/b"), "b");
    pack(&t.path().join("src/a"), "a");
    fs::create_dir_all(t.path().join("src/notes")).unwrap();
    pack(&t.path().join("src/.hidden"), "h");
    assert_eq!(names(&ws(&t)), ["a", "b"]);
}

#[test]
fn members_missing_packs_dir() {
    let t = root(Some("src"));
    let e = ws(&t).members().unwrap_err().to_string();
    assert!(e.contains("packs directory src/ not found"), "{e}");
}

fn two() -> tempfile::TempDir {
    let t = root(Some("src"));
    pack(&t.path().join("src/a"), "a");
    pack(&t.path().join("src/b"), "b");
    t
}

#[test]
fn select_explicit() {
    let t = two();
    let w = ws(&t);
    let m = w.select(Some("b"), &w.root, false).unwrap().unwrap();
    assert_eq!(m.name, "b");
    assert_eq!(m.dir, w.root.join("src/b"));
}

#[test]
fn select_unknown() {
    let t = two();
    let w = ws(&t);
    let e = w
        .select(Some("zz"), &w.root, false)
        .unwrap_err()
        .to_string();
    assert!(e.contains("no pack named zz in src/ (one of: a, b)"), "{e}");
}

#[test]
fn select_from_cwd_nested() {
    let t = two();
    let w = ws(&t);
    let cwd = w.root.join("src/a/default");
    fs::create_dir_all(&cwd).unwrap();
    let m = w.select(None, &cwd, false).unwrap().unwrap();
    assert_eq!(m.name, "a");
}

#[test]
fn select_root_whole() {
    let t = two();
    let w = ws(&t);
    assert!(w.select(None, &w.root, false).unwrap().is_none());
}

#[test]
fn select_single_fallback() {
    let t = root(Some("src"));
    pack(&t.path().join("src/a"), "a");
    let w = ws(&t);
    let m = w.select(None, &w.root, true).unwrap().unwrap();
    assert_eq!(m.name, "a");
}

#[test]
fn select_ambiguous() {
    let t = two();
    let w = ws(&t);
    let e = w.select(None, &w.root, true).unwrap_err().to_string();
    assert!(
        e.contains("more than one pack; pass --pack <name> (one of: a, b)"),
        "{e}"
    );
}

#[test]
fn scaffold_matches_e2e_case() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cases/scaffold/src");
    let files = crbl_packer::workspace::scaffold("scaffold");
    assert_eq!(files.len(), 2);
    for (rel, contents) in files {
        assert_eq!(
            fs::read_to_string(base.join(rel)).unwrap(),
            contents,
            "{rel}"
        );
    }
}

fn ask(name: &str, interactive: bool, input: &str) -> (String, String) {
    let mut err = Vec::new();
    let got =
        crbl_packer::workspace::ask_underscore(name, interactive, &mut input.as_bytes(), &mut err)
            .unwrap();
    (got, String::from_utf8(err).unwrap())
}

#[test]
fn underscore_prompt_accepts_yes_and_default() {
    for answer in ["y\n", "Y\n", "yes\n", "\n"] {
        let (got, err) = ask("acme-dns", true, answer);
        assert_eq!(got, "acme_dns", "{answer:?}");
        assert!(err.contains("use acme_dns instead? [Y/n]"), "{err}");
    }
}

#[test]
fn underscore_prompt_keeps_name_on_no_or_eof() {
    for answer in ["n\n", "no\n", ""] {
        assert_eq!(ask("acme-dns", true, answer).0, "acme-dns", "{answer:?}");
    }
}

#[test]
fn underscore_hint_without_terminal() {
    let (got, err) = ask("acme-dns", false, "");
    assert_eq!(got, "acme-dns");
    assert!(err.contains("acme_dns"), "{err}");
    assert!(!err.contains("[Y/n]"), "{err}");
}

#[test]
fn no_underscore_prompt_when_not_needed() {
    assert_eq!(
        ask("acme_dns", true, "n\n"),
        ("acme_dns".into(), String::new())
    );
    // `a-_b` would become `a__b`, which is not a valid name.
    assert_eq!(ask("a-_b", true, "y\n"), ("a-_b".into(), String::new()));
}

#[test]
fn package_json_rename_keeps_layout_and_matching_display_name() {
    use crbl_packer::workspace::renamed_package_json;
    let t = "{\n  \"name\": \"acme-dns\",\n  \"version\": \"0.1.0\",\n  \"displayName\": \"acme-dns\"\n}\n";
    assert_eq!(
        renamed_package_json(t, "acme-dns", "acme_dns").unwrap(),
        "{\n  \"name\": \"acme_dns\",\n  \"version\": \"0.1.0\",\n  \"displayName\": \"acme_dns\"\n}\n"
    );
    // A display name chosen by hand is kept.
    let t = r#"{"name": "acme-dns", "displayName": "Acme DNS"}"#;
    assert_eq!(
        renamed_package_json(t, "acme-dns", "acme_dns").unwrap(),
        r#"{"name": "acme_dns", "displayName": "Acme DNS"}"#
    );
}
