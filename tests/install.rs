mod common;

use assert_cmd::Command;
use common::*;
use crbl_packer::diag::Diagnostics;
use crbl_packer::manifest::{DepSource, parse_manifest};
use predicates::prelude::*;
use std::path::Path;

const API: &str = "/repos/o/r/releases/tags/t";

struct Env {
    t: tempfile::TempDir,
    stub: Stub,
    crbl: Vec<u8>,
}

impl Env {
    fn new() -> Env {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("p")).unwrap();
        Env {
            t,
            stub: Stub::start(),
            crbl: leaf_crbl(),
        }
    }
    fn src(&self) -> std::path::PathBuf {
        self.t.path().join("p")
    }
    fn cache(&self) -> std::path::PathBuf {
        self.t.path().join("cache")
    }
    fn manifest(&self) -> std::path::PathBuf {
        self.src().join("crbl-packer.yml")
    }
    /// Release with these assets: (name, body, api digest).
    fn release(&self, assets: &[(&str, Vec<u8>, Option<String>)]) {
        let list: Vec<String> = assets
            .iter()
            .map(|(name, body, digest)| {
                self.stub.route(&format!("/dl/{name}"), 200, body.clone());
                let d = digest
                    .as_ref()
                    .map_or("null".to_owned(), |h| format!("\"sha256:{h}\""));
                format!(
                    r#"{{"name":"{name}","browser_download_url":"{}","digest":{d}}}"#,
                    self.stub.url(&format!("/dl/{name}"))
                )
            })
            .collect();
        self.stub.route(
            API,
            200,
            format!(r#"{{"tag_name":"t","assets":[{}]}}"#, list.join(",")),
        );
    }
    fn cmd(&self, extra: &[&str]) -> Command {
        let mut c = Command::cargo_bin("crbl-packer").unwrap();
        c.env("CRBL_PACKER_GITHUB_API", &self.stub.base)
            .env("CRBL_PACKER_CACHE", self.cache())
            .env_remove("GITHUB_TOKEN")
            .args(["install", "gh", "o/r@t"])
            .args(extra)
            .arg(self.src());
        c
    }
    fn dep(&self) -> DepSource {
        let mut d = Diagnostics::default();
        let text = std::fs::read(self.manifest()).unwrap();
        let m = parse_manifest(&text, Path::new("."), &mut d).unwrap();
        m.deps.into_iter().find(|x| x.alias == "gh").unwrap().source
    }
    fn url(&self, name: &str) -> String {
        self.stub.url(&format!("/dl/{name}"))
    }
}

fn hex_line(h: &str, name: &str) -> Vec<u8> {
    format!("{h}  {name}\n").into_bytes()
}

#[test]
fn installs_single_asset_into_new_manifest() {
    let e = Env::new();
    let h = sha(&e.crbl);
    e.release(&[("a.crbl", e.crbl.clone(), None)]);
    e.cmd(&[])
        .assert()
        .success()
        .stdout(predicate::str::ends_with(format!(
            "installed gh: o/r@t a.crbl sha256:{h}\n"
        )));
    assert_eq!(
        e.dep(),
        DepSource::Url {
            url: e.url("a.crbl"),
            sha256: h.clone()
        }
    );
    assert!(e.cache().join("sha256").join(format!("{h}.crbl")).is_file());
    // The cache makes the next build offline.
    write(
        &e.src(),
        "default/pipelines/main/conf.yml",
        "output: default\nfunctions:\n  - id: chain\n    filter: 'true'\n    conf:\n      processor: \"@gh/normalize\"\n",
    );
    let (src, cache, out) = (e.src(), e.cache(), e.t.path().join("out.crbl"));
    drop(e.stub);
    Command::cargo_bin("crbl-packer")
        .unwrap()
        .env("CRBL_PACKER_CACHE", cache)
        .args(["build", src.to_str().unwrap(), "-o", out.to_str().unwrap()])
        .assert()
        .success();
}

#[test]
fn asset_flag_picks_among_several() {
    let e = Env::new();
    e.release(&[
        ("a.crbl", b"x".to_vec(), None),
        ("b.crbl", e.crbl.clone(), None),
    ]);
    e.cmd(&["--asset", "b.crbl"]).assert().success();
    assert!(matches!(e.dep(), DepSource::Url { url, .. } if url == e.url("b.crbl")));
}

#[test]
fn ambiguous_assets_fail_and_list_names() {
    let e = Env::new();
    e.release(&[
        ("a.crbl", e.crbl.clone(), None),
        ("b.crbl", e.crbl.clone(), None),
    ]);
    e.cmd(&[])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("a.crbl").and(predicate::str::contains("b.crbl")));
    assert!(!e.manifest().exists());
}

#[test]
fn missing_tag_fails() {
    let e = Env::new();
    e.cmd(&[])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("release t not found in o/r"));
}

#[test]
fn sha256sums_match_passes() {
    let e = Env::new();
    let h = sha(&e.crbl);
    e.release(&[
        ("a.crbl", e.crbl.clone(), None),
        ("SHA256SUMS", hex_line(&h, "a.crbl"), None),
    ]);
    e.cmd(&[])
        .assert()
        .success()
        .stdout(predicate::str::contains("no published checksum").not());
}

#[test]
fn sha256sums_mismatch_fails() {
    let e = Env::new();
    e.release(&[
        ("a.crbl", e.crbl.clone(), None),
        ("SHA256SUMS", hex_line(&"0".repeat(64), "a.crbl"), None),
    ]);
    e.cmd(&[])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("SHA256SUMS"));
    assert!(!e.manifest().exists());
}

#[test]
fn dot_sha256_match_passes() {
    let e = Env::new();
    let h = sha(&e.crbl);
    e.release(&[
        ("a.crbl", e.crbl.clone(), None),
        ("a.crbl.sha256", hex_line(&h, "a.crbl"), None),
    ]);
    e.cmd(&[]).assert().success();
}

#[test]
fn dot_sha256_mismatch_fails() {
    let e = Env::new();
    e.release(&[
        ("a.crbl", e.crbl.clone(), None),
        (
            "a.crbl.sha256",
            format!("{}\n", "0".repeat(64)).into_bytes(),
            None,
        ),
    ]);
    e.cmd(&[])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("a.crbl.sha256"));
}

#[test]
fn api_digest_mismatch_fails() {
    let e = Env::new();
    e.release(&[("a.crbl", e.crbl.clone(), Some("0".repeat(64)))]);
    e.cmd(&[])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("digest"));
}

#[test]
fn no_checksum_prints_note() {
    let e = Env::new();
    e.release(&[("a.crbl", e.crbl.clone(), None)]);
    e.cmd(&[])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "no published checksum found for a.crbl",
        ));
}

#[test]
fn non_crbl_asset_fails() {
    let e = Env::new();
    let h = sha(&e.crbl);
    e.release(&[
        ("a.crbl", e.crbl.clone(), None),
        ("SHA256SUMS", hex_line(&h, "a.crbl"), None),
    ]);
    std::fs::write(e.manifest(), "deps: {}\n").unwrap();
    e.cmd(&["--asset", "SHA256SUMS"]).assert().code(1);
    assert_eq!(std::fs::read_to_string(e.manifest()).unwrap(), "deps: {}\n");
}

#[test]
fn reinstall_upgrades_entry() {
    let e = Env::new();
    let h = sha(&e.crbl);
    let old = format!(
        "# mine\ndeps:\n  gh:\n    url: https://old/x.crbl\n    sha256: {}\n  other:\n    path: ../o # keep\n",
        "c".repeat(64)
    );
    std::fs::write(e.manifest(), &old).unwrap();
    e.release(&[("a.crbl", e.crbl.clone(), None)]);
    e.cmd(&[]).assert().success();
    assert_eq!(
        std::fs::read_to_string(e.manifest()).unwrap(),
        format!(
            "# mine\ndeps:\n  gh:\n    url: {}\n    sha256: {h}\n  other:\n    path: ../o # keep\n",
            e.url("a.crbl")
        )
    );
}

#[test]
fn replacing_path_dep_says_so() {
    let e = Env::new();
    std::fs::write(e.manifest(), "deps:\n  gh:\n    path: ../gh\n").unwrap();
    e.release(&[("a.crbl", e.crbl.clone(), None)]);
    e.cmd(&[])
        .assert()
        .success()
        .stdout(predicate::str::contains("replaced path dependency gh"));
}

#[test]
fn sends_github_token_to_api_only() {
    let e = Env::new();
    e.release(&[("a.crbl", e.crbl.clone(), None)]);
    e.cmd(&[]).env("GITHUB_TOKEN", "tkn").assert().success();
    let auth = |p: &str| {
        e.stub
            .hits()
            .into_iter()
            .find(|h| h.path == p)
            .unwrap()
            .headers
            .into_iter()
            .find(|(k, _)| k == "authorization")
            .map(|(_, v)| v)
    };
    assert_eq!(auth(API).as_deref(), Some("Bearer tkn"));
    assert_eq!(auth("/dl/a.crbl"), None);
}

#[test]
fn rate_limited_api_suggests_token() {
    let e = Env::new();
    e.stub.route(API, 403, "rate limited");
    e.cmd(&[])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("GITHUB_TOKEN"));
}

#[test]
fn invalid_alias_is_refused() {
    let e = Env::new();
    Command::cargo_bin("crbl-packer")
        .unwrap()
        .env("CRBL_PACKER_GITHUB_API", &e.stub.base)
        .args(["install", "Bad__alias", "o/r@t"])
        .arg(e.src())
        .assert()
        .code(1);
    assert!(e.stub.hits().is_empty());
}

#[test]
fn misnamed_manifest_is_refused() {
    let e = Env::new();
    std::fs::write(e.src().join("crbl-packer.yaml"), "deps: {}\n").unwrap();
    e.release(&[("a.crbl", e.crbl.clone(), None)]);
    e.cmd(&[])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("crbl-packer.yaml"));
    assert!(!e.manifest().exists());
}

#[test]
fn every_failure_leaves_manifest_untouched() {
    let e = Env::new();
    let old = "# keep me\ndeps:\n  other:\n    path: ../o\n";
    std::fs::write(e.manifest(), old).unwrap();
    e.release(&[
        ("a.crbl", e.crbl.clone(), Some("0".repeat(64))),
        ("b.crbl", e.crbl.clone(), None),
    ]);
    e.cmd(&[]).assert().code(1); // ambiguous
    e.cmd(&["--asset", "a.crbl"]).assert().code(1); // digest mismatch
    e.cmd(&["--asset", "nope.crbl"]).assert().code(1); // no such asset
    assert_eq!(std::fs::read_to_string(e.manifest()).unwrap(), old);
}

#[cfg(unix)]
#[test]
fn install_keeps_manifest_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let e = Env::new();
    std::fs::write(e.manifest(), "deps:\n  other:\n    path: ../o\n").unwrap();
    std::fs::set_permissions(e.manifest(), std::fs::Permissions::from_mode(0o644)).unwrap();
    e.release(&[("a.crbl", e.crbl.clone(), None)]);
    e.cmd(&[]).assert().success();
    let mode = std::fs::metadata(e.manifest())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o644);
}

#[cfg(unix)]
#[test]
fn new_manifest_is_0644() {
    use std::os::unix::fs::PermissionsExt;
    let e = Env::new();
    e.release(&[("a.crbl", e.crbl.clone(), None)]);
    e.cmd(&[]).assert().success();
    let mode = std::fs::metadata(e.manifest())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o644);
}
