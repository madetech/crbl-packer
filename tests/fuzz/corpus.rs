//! The corpus of cases a real Cribl rejected, and how to turn one back into a pack tree.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use crbl_packer::tree::PackTree;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Pipeline,
    Routes,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CorpusCase {
    /// The Cribl build that rejected the case.
    pub cribl: String,
    pub kind: Kind,
    /// What Cribl said.
    pub reason: String,
    pub case: Value,
}

/// `<function id or "routes">-<first 8 hex of sha256 of the canonical JSON>.yml`.
pub fn file_name(c: &CorpusCase) -> String {
    let json = serde_json::to_string(&c.case).expect("a Value serialises");
    let hash: String = Sha256::digest(json.as_bytes())
        .iter()
        .take(4)
        .map(|b| format!("{b:02x}"))
        .collect();
    let stem = match c.kind {
        Kind::Pipeline => c.case["id"].as_str().unwrap_or("function"),
        Kind::Routes => "routes",
    };
    format!("{stem}-{hash}.yml")
}

/// Writes the case under `dir`; writing the same case again rewrites the same file.
pub fn write(dir: &Path, c: &CorpusCase) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(file_name(c));
    let yaml = serde_yaml_ng::to_string(c).map_err(std::io::Error::other)?;
    std::fs::write(&path, yaml)?;
    Ok(path)
}

/// Every `.yml` case under `dir`, sorted by path.
pub fn read_all(dir: &Path) -> Vec<(PathBuf, CorpusCase)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "yml"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|p| {
            let text = std::fs::read_to_string(&p).unwrap();
            let case =
                serde_yaml_ng::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
            (p, case)
        })
        .collect()
}

pub fn file_of(c: &CorpusCase) -> &'static str {
    match c.kind {
        Kind::Pipeline => "default/pipelines/fz_0/conf.yml",
        Kind::Routes => "default/pipelines/route.yml",
    }
}

fn marker(value: &str) -> Value {
    json!({"id": "eval", "filter": "true", "conf": {"add": [{"name": "fz_reached", "value": value}]}})
}

fn yaml(v: &Value) -> Vec<u8> {
    serde_yaml_ng::to_string(v).unwrap().into_bytes()
}

/// A pack tree holding the case: a pipeline `fz_0` with the case as its first function, or a
/// route table with the case, plus the pipeline `fz_target`.
pub fn tree_for(c: &CorpusCase) -> PackTree {
    let mut tree = PackTree::new();
    match c.kind {
        Kind::Pipeline => {
            tree.insert(
                file_of(c),
                yaml(&json!({"functions": [c.case, marker("'fz_0'")]})),
            );
            tree.insert(
                "default/pipelines/route.yml",
                yaml(&json!({"id": "default", "routes": [{
                    "id": "fz_0", "name": "fz_0", "pipeline": "fz_0",
                    "filter": "true", "final": true, "output": "default"}]})),
            );
        }
        Kind::Routes => {
            tree.insert(file_of(c), yaml(&c.case));
            tree.insert(
                "default/pipelines/fz_target/conf.yml",
                yaml(&json!({"functions": [marker("'fz_target'")]})),
            );
        }
    }
    tree
}
