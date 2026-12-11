//! Parsing of `crbl-packer.yml`.

use crate::diag::{Code, Diag, Diagnostics};
use crate::layout::MANIFEST;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq)]
pub struct DepSpec {
    pub alias: String,
    pub path: PathBuf,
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
    path: String,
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
    let deps = raw
        .deps
        .into_iter()
        .map(|(alias, d)| DepSpec {
            alias,
            path: base_dir.join(d.path),
        })
        .collect();
    Some(Manifest { deps })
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
                    path: "/base/../a.crbl".into()
                },
                DepSpec {
                    alias: "zeta".into(),
                    path: "/base/z".into()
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
}
