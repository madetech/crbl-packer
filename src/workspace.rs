//! Workspace root discovery and pack selection.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

use crate::layout::MANIFEST;

pub const DEFAULT_PACKS: &str = "packs";
pub const DIST: &str = "dist";

#[derive(Debug, Clone)]
pub struct Workspace {
    pub root: PathBuf,
    pub packs_rel: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    pub dir: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWs {
    packs: Option<String>,
}

/// `Ok(None)`: not a workspace file (no `workspace:` key).
pub fn parse_root(text: &str) -> Result<Option<String>, String> {
    let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(text).map_err(|e| e.to_string())?;
    let Some(map) = value.as_mapping() else {
        return Ok(None);
    };
    let Some(ws) = map.get("workspace") else {
        return Ok(None);
    };
    if let Some(key) = map.keys().find(|k| k.as_str() != Some("workspace")) {
        return Err(format!(
            "unexpected top-level key {key:?} in a workspace file (only `workspace:` is allowed)"
        ));
    }
    let raw: RawWs = if ws.is_null() {
        RawWs { packs: None }
    } else {
        serde_yaml_ng::from_value(ws.clone()).map_err(|e| e.to_string())?
    };
    let packs = raw.packs.unwrap_or_else(|| DEFAULT_PACKS.to_string());
    let p = Path::new(&packs);
    let bad = packs.is_empty()
        || p.is_absolute()
        || p.components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)));
    if bad {
        return Err(format!(
            "workspace.packs must be a relative path without `..`, got {packs:?}"
        ));
    }
    Ok(Some(packs))
}

/// Walk up from `start` to the nearest workspace root file.
pub fn find(start: &Path) -> Result<Workspace> {
    let start = start
        .canonicalize()
        .with_context(|| format!("cannot read {}", start.display()))?;
    for dir in start.ancestors() {
        let file = dir.join(MANIFEST);
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let parsed = parse_root(&text).map_err(|e| anyhow!("{}: {e}", file.display()))?;
        if let Some(packs_rel) = parsed {
            return Ok(Workspace {
                root: dir.to_path_buf(),
                packs_rel,
            });
        }
    }
    bail!("no crbl-packer workspace here (run crbl-packer init)")
}

impl Workspace {
    pub fn packs_dir(&self) -> PathBuf {
        self.root.join(&self.packs_rel)
    }

    pub fn dist_dir(&self) -> PathBuf {
        self.root.join(DIST)
    }

    /// Immediate subdirectories of the packs dir holding a `package.json`, sorted by name.
    pub fn members(&self) -> Result<Vec<Member>> {
        let dir = self.packs_dir();
        if !dir.is_dir() {
            bail!("packs directory {}/ not found", self.packs_rel);
        }
        let mut out = Vec::new();
        for entry in
            std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))?
        {
            let path = entry?.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('.') || !path.join("package.json").is_file() {
                continue;
            }
            out.push(Member {
                name: name.to_string(),
                dir: path.clone(),
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// Pick a pack: `explicit` name, else the member containing `cwd`, else (with
    /// `single_fallback`) the only member. `Ok(None)` means the whole workspace.
    pub fn select(
        &self,
        explicit: Option<&str>,
        cwd: &Path,
        single_fallback: bool,
    ) -> Result<Option<Member>> {
        let members = self.members()?;
        let list = || {
            members
                .iter()
                .map(|m| m.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        if let Some(name) = explicit {
            return match members.iter().find(|m| m.name == name) {
                Some(m) => Ok(Some(m.clone())),
                None => bail!(
                    "no pack named {name} in {}/ (one of: {})",
                    self.packs_rel,
                    list()
                ),
            };
        }
        let cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
        for m in &members {
            let dir = m.dir.canonicalize().unwrap_or_else(|_| m.dir.clone());
            if cwd.starts_with(&dir) {
                return Ok(Some(m.clone()));
            }
        }
        if !single_fallback {
            return Ok(None);
        }
        match members.as_slice() {
            [only] => Ok(Some(only.clone())),
            [] => bail!("no packs found in {}/", self.packs_rel),
            _ => bail!(
                "more than one pack; pass --pack <name> (one of: {})",
                list()
            ),
        }
    }
}
