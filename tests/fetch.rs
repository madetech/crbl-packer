mod common;

use common::*;
use crbl_packer::diag::Code;
use crbl_packer::fetch::cache_path;
use crbl_packer::{BuildOptions, BuildResult, build_pack_with};
use std::path::Path;

fn build(src: &Path, cache: &Path) -> BuildResult {
    build_pack_with(
        src,
        &BuildOptions {
            cache_dir: Some(cache.to_path_buf()),
        },
    )
}

fn codes(r: &BuildResult) -> Vec<Code> {
    r.diags.items.iter().map(|d| d.code).collect()
}

fn ok(r: &BuildResult) {
    assert!(!r.diags.has_errors(), "{:?}", r.diags.items);
}

#[test]
fn downloads_then_builds_offline_from_cache() {
    let t = tempfile::tempdir().unwrap();
    let bytes = leaf_crbl();
    let h = sha(&bytes);
    let src = t.path().join("p");
    let cache = t.path().join("cache");
    {
        let stub = Stub::start();
        stub.route("/leaf.crbl", 200, bytes.clone());
        parent(&src, &url_manifest("leaf", &stub.url("/leaf.crbl"), &h));
        ok(&build(&src, &cache));
        assert_eq!(stub.paths(), vec!["/leaf.crbl"]);
    }
    // Stub dropped: the URL is dead now, the cache must serve the build.
    let r = build(&src, &cache);
    ok(&r);
    assert!(
        r.tree
            .paths()
            .any(|p| p == "default/pipelines/leaf__normalize/conf.yml")
    );
}

#[test]
fn output_matches_path_dep_on_same_crbl() {
    let t = tempfile::tempdir().unwrap();
    let bytes = leaf_crbl();
    let stub = Stub::start();
    stub.route("/leaf.crbl", 200, bytes.clone());
    let remote = t.path().join("remote");
    parent(
        &remote,
        &url_manifest("leaf", &stub.url("/leaf.crbl"), &sha(&bytes)),
    );
    let file = t.path().join("leaf.crbl");
    std::fs::write(&file, &bytes).unwrap();
    let local = t.path().join("local");
    parent(
        &local,
        &format!("deps:\n  leaf:\n    path: {}\n", file.display()),
    );
    let (a, b) = (
        build(&remote, &t.path().join("c")),
        build(&local, &t.path().join("c")),
    );
    ok(&a);
    ok(&b);
    assert_eq!(
        a.tree.to_crbl_bytes().unwrap(),
        b.tree.to_crbl_bytes().unwrap()
    );
}

#[test]
fn checksum_mismatch_reports_and_caches_nothing() {
    let t = tempfile::tempdir().unwrap();
    let bytes = leaf_crbl();
    let stub = Stub::start();
    stub.route("/leaf.crbl", 200, bytes.clone());
    let src = t.path().join("p");
    let cache = t.path().join("cache");
    let wrong = "0".repeat(64);
    parent(&src, &url_manifest("leaf", &stub.url("/leaf.crbl"), &wrong));
    let r = build(&src, &cache);
    assert!(
        codes(&r).contains(&Code::DepChecksumMismatch),
        "{:?}",
        r.diags.items
    );
    let msg = &r.diags.items[0].message;
    assert!(msg.contains(&wrong) && msg.contains(&sha(&bytes)), "{msg}");
    let stored = std::fs::read_dir(cache.join("sha256"))
        .map(|d| d.count())
        .unwrap_or(0);
    assert_eq!(stored, 0);
}

#[test]
fn http_404_is_fetch_failed() {
    let t = tempfile::tempdir().unwrap();
    let stub = Stub::start();
    let src = t.path().join("p");
    parent(
        &src,
        &url_manifest("leaf", &stub.url("/missing.crbl"), &"a".repeat(64)),
    );
    let r = build(&src, &t.path().join("cache"));
    assert!(
        codes(&r).contains(&Code::DepFetchFailed),
        "{:?}",
        r.diags.items
    );
    assert!(
        r.diags.items[0].message.contains("404"),
        "{:?}",
        r.diags.items
    );
}

#[test]
fn corrupted_cache_file_is_refetched() {
    let t = tempfile::tempdir().unwrap();
    let bytes = leaf_crbl();
    let h = sha(&bytes);
    let stub = Stub::start();
    stub.route("/leaf.crbl", 200, bytes.clone());
    let cache = t.path().join("cache");
    let cached = cache_path(&cache, &h);
    std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
    std::fs::write(&cached, b"junk").unwrap();
    let src = t.path().join("p");
    parent(&src, &url_manifest("leaf", &stub.url("/leaf.crbl"), &h));
    ok(&build(&src, &cache));
    assert_eq!(stub.paths().len(), 1);
    assert_eq!(sha(&std::fs::read(&cached).unwrap()), h);
}

#[test]
fn follows_redirect() {
    let t = tempfile::tempdir().unwrap();
    let bytes = leaf_crbl();
    let stub = Stub::start();
    let cdn = stub.url("/cdn/leaf.crbl");
    stub.route_with("/leaf.crbl", 302, "", &[("Location", &cdn)]);
    stub.route("/cdn/leaf.crbl", 200, bytes.clone());
    let src = t.path().join("p");
    parent(
        &src,
        &url_manifest("leaf", &stub.url("/leaf.crbl"), &sha(&bytes)),
    );
    ok(&build(&src, &t.path().join("cache")));
    assert_eq!(stub.paths(), vec!["/leaf.crbl", "/cdn/leaf.crbl"]);
}

#[test]
fn nested_source_dep_with_url_dep_builds() {
    let t = tempfile::tempdir().unwrap();
    let bytes = leaf_crbl();
    let stub = Stub::start();
    stub.route("/leaf.crbl", 200, bytes.clone());
    let mid = t.path().join("mid");
    parent(
        &mid,
        &url_manifest("leaf", &stub.url("/leaf.crbl"), &sha(&bytes)),
    );
    let top = t.path().join("top");
    write(
        &top,
        "crbl-packer.yml",
        &format!("deps:\n  mid:\n    path: {}\n", mid.display()),
    );
    write(
        &top,
        "default/pipelines/main/conf.yml",
        "output: default\nfunctions:\n  - id: chain\n    filter: 'true'\n    conf:\n      processor: \"@mid/main\"\n",
    );
    let cache = t.path().join("cache");
    ok(&build(&top, &cache));
    assert!(cache_path(&cache, &sha(&bytes)).is_file());
}

#[test]
fn unusable_cache_dir_is_fetch_failed() {
    let t = tempfile::tempdir().unwrap();
    let bytes = leaf_crbl();
    let stub = Stub::start();
    stub.route("/leaf.crbl", 200, bytes.clone());
    let cache = t.path().join("cache-is-a-file");
    std::fs::write(&cache, b"x").unwrap();
    let src = t.path().join("p");
    parent(
        &src,
        &url_manifest("leaf", &stub.url("/leaf.crbl"), &sha(&bytes)),
    );
    let r = build(&src, &cache);
    assert!(
        codes(&r).contains(&Code::DepFetchFailed),
        "{:?}",
        r.diags.items
    );
    assert!(
        r.diags.items[0].message.contains("cache-is-a-file"),
        "{:?}",
        r.diags.items
    );
}

#[test]
fn hashes_bytes_as_served_even_with_gzip_content_encoding() {
    // A host that serves the .crbl with Content-Encoding: gzip must not have it
    // decompressed before hashing: the pin is the hash of the file as published.
    let t = tempfile::tempdir().unwrap();
    let bytes = leaf_crbl();
    let stub = Stub::start();
    stub.route_with(
        "/leaf.crbl",
        200,
        bytes.clone(),
        &[("Content-Encoding", "gzip")],
    );
    let src = t.path().join("p");
    parent(
        &src,
        &url_manifest("leaf", &stub.url("/leaf.crbl"), &sha(&bytes)),
    );
    ok(&build(&src, &t.path().join("cache")));
}

#[test]
fn fetch_cached_returns_the_verified_bytes() {
    let t = tempfile::tempdir().unwrap();
    let bytes = leaf_crbl();
    let h = sha(&bytes);
    let stub = Stub::start();
    stub.route("/leaf.crbl", 200, bytes.clone());
    let agent = crbl_packer::fetch::agent();
    let cache = t.path().join("cache");
    for _ in 0..2 {
        // first: downloaded; second: cache hit
        let got =
            crbl_packer::fetch::fetch_cached(&agent, &stub.url("/leaf.crbl"), &h, Some(&cache))
                .unwrap();
        assert_eq!(got, bytes);
    }
}
