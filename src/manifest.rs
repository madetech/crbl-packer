//! Parsing of `crbl-packer.yml`.

use crate::diag::{Code, Diag, Diagnostics};
use crate::layout::MANIFEST;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Where a dependency comes from.
#[derive(Debug, PartialEq, Clone)]
pub enum DepSource {
    /// A source directory or `.crbl`, resolved against the manifest's directory.
    Path(PathBuf),
    /// A remote `.crbl`, pinned by its lowercase hex sha256.
    Url { url: String, sha256: String },
}

#[derive(Debug, PartialEq)]
pub struct DepSpec {
    pub alias: String,
    pub source: DepSource,
}

#[derive(Debug, PartialEq)]
pub struct Manifest {
    pub deps: Vec<DepSpec>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    #[serde(default)]
    deps: BTreeMap<String, RawDep>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDep {
    path: Option<String>,
    url: Option<String>,
    sha256: Option<String>,
}

/// 64 hex characters (either case).
pub fn valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `https` anywhere; `http` only to a loopback host (for tests).
pub fn url_allowed(url: &str) -> bool {
    let Ok(uri) = url.parse::<ureq::http::Uri>() else {
        return false;
    };
    match (uri.scheme_str(), uri.host()) {
        (Some("https"), Some(_)) => true,
        (Some("http"), Some(h)) => matches!(h, "127.0.0.1" | "localhost" | "[::1]" | "::1"),
        _ => false,
    }
}

fn dep_source(alias: &str, d: RawDep, base_dir: &Path) -> Result<DepSource, String> {
    match (d.path, d.url, d.sha256) {
        (Some(p), None, None) => Ok(DepSource::Path(base_dir.join(p))),
        (None, Some(url), Some(sha)) => {
            if !url_allowed(&url) {
                Err(format!(
                    "dep '{alias}': url must be https (http only for localhost): {url}"
                ))
            } else if !valid_sha256(&sha) {
                Err(format!("dep '{alias}': sha256 must be 64 hex characters"))
            } else {
                Ok(DepSource::Url {
                    url,
                    sha256: sha.to_ascii_lowercase(),
                })
            }
        }
        (None, Some(_), None) => Err(format!("dep '{alias}': url requires sha256")),
        (Some(_), None, Some(_)) => Err(format!("dep '{alias}': sha256 is only for url deps")),
        _ => Err(format!("dep '{alias}': give exactly one of path or url")),
    }
}

/// Aliases: lowercase ASCII letters, digits, `-` and single `_` separators,
/// starting and ending with a letter or digit (no `__`).
pub fn valid_alias(a: &str) -> bool {
    let (Some(first), Some(last)) = (a.chars().next(), a.chars().last()) else {
        return false;
    };
    let edge = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    edge(first)
        && edge(last)
        && !a.contains("__")
        && a.chars().all(|c| edge(c) || c == '-' || c == '_')
}

pub fn parse_manifest(bytes: &[u8], base_dir: &Path, diags: &mut Diagnostics) -> Option<Manifest> {
    let value = crate::yaml::parse(bytes, MANIFEST, diags)?;
    let raw: RawManifest = match serde_yaml_ng::from_value(value) {
        Ok(r) => r,
        Err(e) => {
            diags.push(Diag::new(
                Code::ManifestInvalid,
                Some(MANIFEST),
                e.to_string(),
            ));
            return None;
        }
    };
    let mut ok = true;
    for alias in raw.deps.keys() {
        if !valid_alias(alias) {
            ok = false;
            diags.push(Diag::new(
                Code::InvalidAlias,
                Some(MANIFEST),
                format!("invalid alias '{alias}'"),
            ));
        }
    }
    if !ok {
        return None;
    }
    let mut deps = Vec::new();
    for (alias, d) in raw.deps {
        match dep_source(&alias, d, base_dir) {
            Ok(source) => deps.push(DepSpec { alias, source }),
            Err(msg) => {
                ok = false;
                diags.push(Diag::new(Code::ManifestInvalid, Some(MANIFEST), msg));
            }
        }
    }
    ok.then_some(Manifest { deps })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(src: &str) -> (Option<Manifest>, Diagnostics) {
        let mut d = Diagnostics::default();
        let m = parse_manifest(src.as_bytes(), Path::new("/base"), &mut d);
        (m, d)
    }

    #[test]
    fn parses_deps_sorted_by_alias() {
        let (m, _) = run("deps:\n  zeta: {path: z}\n  alpha: {path: ../a.crbl}\n");
        assert_eq!(
            m.unwrap().deps,
            vec![
                DepSpec {
                    alias: "alpha".into(),
                    source: DepSource::Path("/base/../a.crbl".into())
                },
                DepSpec {
                    alias: "zeta".into(),
                    source: DepSource::Path("/base/z".into())
                },
            ]
        );
    }

    #[test]
    fn rejects_bad_aliases() {
        for a in ["Bad", "a__b", "_a", "a_", "a/b", "", "a.b"] {
            assert!(!valid_alias(a), "{a}");
        }
        for a in ["a", "a_b", "a-b", "common2"] {
            assert!(valid_alias(a), "{a}");
        }
    }

    #[test]
    fn bad_alias_in_manifest_is_error() {
        let (m, d) = run("deps:\n  a__b: {path: x}\n");
        assert!(m.is_none());
        assert_eq!(d.items.len(), 1);
        assert_eq!(d.items[0].code, Code::InvalidAlias);
        assert_eq!(d.items[0].file.as_deref(), Some("crbl-packer.yml"));
    }

    #[test]
    fn missing_path_is_manifest_invalid() {
        let (m, d) = run("deps:\n  a: {}\n");
        assert!(m.is_none());
        assert_eq!(d.items[0].code, Code::ManifestInvalid);
    }

    #[test]
    fn unknown_key_is_manifest_invalid() {
        let (m, d) = run("dependencies:\n  a: {path: x}\n");
        assert!(m.is_none());
        assert_eq!(d.items[0].code, Code::ManifestInvalid);
    }

    #[test]
    fn bad_yaml_is_yaml_invalid() {
        let (m, d) = run("deps: [");
        assert!(m.is_none());
        assert_eq!(d.items[0].code, Code::YamlInvalid);
    }

    fn hex() -> String {
        "ab".repeat(32)
    }

    fn invalid(src: &str) {
        let (m, d) = run(src);
        assert!(m.is_none(), "{src}");
        assert_eq!(d.items.len(), 1, "{src}: {:?}", d.items);
        assert_eq!(d.items[0].code, Code::ManifestInvalid, "{src}");
    }

    #[test]
    fn parses_url_dep_and_lowercases_hash() {
        let h = "AB".repeat(32);
        let (m, d) = run(&format!(
            "deps:\n  gh:\n    url: https://h/x.crbl\n    sha256: {h}\n"
        ));
        assert!(d.items.is_empty(), "{:?}", d.items);
        assert_eq!(
            m.unwrap().deps[0].source,
            DepSource::Url {
                url: "https://h/x.crbl".into(),
                sha256: hex()
            }
        );
    }

    #[test]
    fn path_and_url_together_is_invalid() {
        invalid(&format!(
            "deps:\n  a: {{path: x, url: 'https://h/x', sha256: {}}}\n",
            hex()
        ));
    }

    #[test]
    fn neither_path_nor_url_is_invalid() {
        invalid(&format!("deps:\n  a: {{sha256: {}}}\n", hex()));
        invalid("deps:\n  a: {}\n");
    }

    #[test]
    fn url_without_sha256_is_invalid() {
        invalid("deps:\n  a: {url: 'https://h/x.crbl'}\n");
    }

    #[test]
    fn sha256_without_url_is_invalid() {
        invalid(&format!("deps:\n  a: {{path: x, sha256: {}}}\n", hex()));
    }

    #[test]
    fn bad_sha256_is_invalid() {
        let short = "a".repeat(63);
        let nonhex = format!("{}g", "a".repeat(63));
        for h in [short, nonhex] {
            invalid(&format!(
                "deps:\n  a: {{url: 'https://h/x', sha256: {h}}}\n"
            ));
        }
        assert!(valid_sha256(&hex()));
        assert!(!valid_sha256(""));
    }

    #[test]
    fn remote_http_is_invalid() {
        invalid(&format!(
            "deps:\n  a: {{url: 'http://example.com/x.crbl', sha256: {}}}\n",
            hex()
        ));
    }

    #[test]
    fn loopback_http_is_allowed() {
        for u in [
            "http://127.0.0.1:8080/x",
            "http://localhost/x",
            "http://[::1]:9/x",
            "https://example.com/x",
        ] {
            assert!(url_allowed(u), "{u}");
        }
    }

    #[test]
    fn non_http_scheme_is_invalid() {
        for u in [
            "ftp://h/x",
            "file:///x",
            "not a url",
            "http://127.0.0.2.evil/x",
        ] {
            assert!(!url_allowed(u), "{u}");
        }
        invalid(&format!(
            "deps:\n  a: {{url: 'ftp://h/x', sha256: {}}}\n",
            hex()
        ));
    }
}
