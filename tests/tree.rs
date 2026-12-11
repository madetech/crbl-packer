use crbl_packer::diag::{Code, Diag};
use crbl_packer::layout;
use crbl_packer::tree::{PackTree, TreeError};
use std::path::Path;

fn sample(order_reversed: bool) -> PackTree {
    let mut files = vec![
        ("package.json", "{}"),
        ("default/pipelines/main/conf.yml", "functions: []\n"),
        ("data/lookups/a.csv", "k,v\n"),
    ];
    if order_reversed {
        files.reverse();
    }
    let mut t = PackTree::new();
    for (p, c) in files {
        t.insert(p, c.as_bytes().to_vec());
    }
    t
}

#[test]
fn crbl_roundtrip_preserves_files() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("x.crbl");
    sample(false).write_crbl(&p).unwrap();
    let back = PackTree::from_crbl(&p).unwrap();
    assert_eq!(back, sample(false));
}

#[test]
fn dir_roundtrip_preserves_files() {
    let dir = tempfile::tempdir().unwrap();
    sample(false).write_dir(dir.path()).unwrap();
    let back = PackTree::from_dir(dir.path()).unwrap();
    assert_eq!(back, sample(false));
}

#[test]
fn crbl_bytes_are_reproducible() {
    assert_eq!(
        sample(false).to_crbl_bytes().unwrap(),
        sample(true).to_crbl_bytes().unwrap()
    );
}

#[test]
fn crbl_has_dir_entries_at_root() {
    let bytes = sample(false).to_crbl_bytes().unwrap();
    let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(&bytes[..]));
    let mut seen = vec![];
    for e in ar.entries().unwrap() {
        let e = e.unwrap();
        let h = e.header();
        seen.push((
            e.path().unwrap().to_string_lossy().into_owned(),
            h.entry_type().is_dir(),
            h.mode().unwrap(),
            h.mtime().unwrap(),
        ));
    }
    let names: Vec<&str> = seen.iter().map(|s| s.0.as_str()).collect();
    assert_eq!(
        names,
        [
            "data",
            "data/lookups",
            "data/lookups/a.csv",
            "default",
            "default/pipelines",
            "default/pipelines/main",
            "default/pipelines/main/conf.yml",
            "package.json"
        ]
    );
    for (n, is_dir, mode, mtime) in seen {
        assert_eq!(mode, if is_dir { 0o755 } else { 0o644 }, "{n}");
        assert_eq!(mtime, 0);
    }
}

#[test]
fn loads_reference_export() {
    let t = PackTree::load(Path::new("tests/fixtures/reference/reference.crbl")).unwrap();
    assert!(t.contains("package.json"));
    assert!(t.contains(&layout::pipeline_conf("outer")));
}

#[test]
fn from_crbl_rejects_garbage() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("bad.crbl");
    std::fs::write(&p, b"not gzip").unwrap();
    assert!(matches!(
        PackTree::from_crbl(&p),
        Err(TreeError::Invalid { .. })
    ));
}

#[test]
fn from_dir_skips_git_and_ds_store() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".git")).unwrap();
    std::fs::write(dir.path().join(".git/HEAD"), "x").unwrap();
    std::fs::write(dir.path().join(".DS_Store"), "x").unwrap();
    std::fs::write(dir.path().join("package.json"), "{}").unwrap();
    let t = PackTree::from_dir(dir.path()).unwrap();
    assert_eq!(t.paths().collect::<Vec<_>>(), ["package.json"]);
}

#[test]
fn layout_pipeline_ids() {
    assert_eq!(
        layout::pipeline_conf("a__b"),
        "default/pipelines/a__b/conf.yml"
    );
    assert_eq!(
        layout::pipeline_id_of("default/pipelines/a__b/conf.yml"),
        Some("a__b")
    );
    assert_eq!(layout::pipeline_id_of(layout::ROUTES), None);
    assert_eq!(
        layout::pipeline_id_of("default/pipelines/a/other.yml"),
        None
    );
}

#[test]
fn diag_display() {
    let d = Diag::new(
        Code::UnknownAlias,
        Some("default/pipelines/main/conf.yml"),
        "unknown alias 'x'",
    );
    assert_eq!(
        d.to_string(),
        "error[unknown-alias] default/pipelines/main/conf.yml: unknown alias 'x'"
    );
    assert_eq!(
        Diag::new(Code::UnrewrittenName, None, "m").to_string(),
        "warning[unrewritten-name]: m"
    );
}

fn evil_crbl(name: &str) -> Vec<u8> {
    let mut h = tar::Header::new_gnu();
    h.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
    h.set_size(1);
    h.set_mode(0o644);
    h.set_entry_type(tar::EntryType::Regular);
    h.set_cksum();
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut b = tar::Builder::new(gz);
    b.append(&h, &b"x"[..]).unwrap();
    b.into_inner().unwrap().finish().unwrap()
}

#[test]
fn from_crbl_rejects_path_traversal() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["../x", "a/../../x", "/abs/x"] {
        let p = dir.path().join("evil.crbl");
        std::fs::write(&p, evil_crbl(name)).unwrap();
        assert!(
            matches!(PackTree::from_crbl(&p), Err(TreeError::Invalid { .. })),
            "{name}"
        );
    }
}

#[test]
fn write_dir_rejects_unsafe_keys() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["../x", "/abs/x"] {
        let mut t = PackTree::new();
        t.insert(name, b"x".to_vec());
        assert!(t.write_dir(dir.path()).is_err(), "{name}");
    }
}

#[test]
fn from_dir_skips_dot_entries_at_any_depth() {
    let dir = tempfile::tempdir().unwrap();
    for p in [
        ".git/HEAD",
        ".github/workflows/ci.yml",
        ".gitignore",
        ".DS_Store",
        "default/.DS_Store",
        "default/pipelines/.hidden/conf.yml",
        "default/pipelines/main/.conf.yml.swp",
        "default/pipelines/main/conf.yml",
        "package.json",
    ] {
        let f = dir.path().join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, "x").unwrap();
    }
    let t = PackTree::from_dir(dir.path()).unwrap();
    assert_eq!(
        t.paths().collect::<Vec<_>>(),
        ["default/pipelines/main/conf.yml", "package.json"]
    );
}
