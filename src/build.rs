//! Build orchestration: recursive dependency builds, vendoring and reference resolution.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_yaml_ng::Value;

use crate::catalogue::STRUCTURED;
use crate::diag::{Code, Diag, Diagnostics};
use crate::include::PLACEHOLDER_ID;
use crate::layout::{MANIFEST, MANIFEST_MISNAMED, ROUTES, pipeline_id_of};
use crate::manifest::{DepSource, Manifest, parse_manifest};
use crate::resolve::{DepIndex, resolve_parent};
use crate::tree::{PackTree, TreeError};
use crate::vendor::vendor;
use crate::yaml;

pub struct BuildResult {
    pub tree: PackTree,
    pub diags: Diagnostics,
}

/// Never panics on bad input. `tree` is meaningful only when !diags.has_errors().
pub fn build_pack(src: &Path) -> BuildResult {
    build_inner(src, &mut Vec::new())
}

fn prefixed(alias: &str, diags: Diagnostics, into: &mut Diagnostics) {
    for mut d in diags.items {
        d.message = format!("[dep {alias}] {}", d.message);
        into.push(d);
    }
}

fn failed(diags: Diagnostics) -> BuildResult {
    BuildResult {
        tree: PackTree::new(),
        diags,
    }
}

fn build_inner(src: &Path, stack: &mut Vec<PathBuf>) -> BuildResult {
    let mut diags = Diagnostics::default();
    let canon = std::fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
    if stack.contains(&canon) {
        let chain: Vec<String> = stack
            .iter()
            .chain(std::iter::once(&canon))
            .map(|p| p.display().to_string())
            .collect();
        diags.push(Diag::new(
            Code::DepCycle,
            None,
            format!("dependency cycle: {}", chain.join(" -> ")),
        ));
        return failed(diags);
    }
    let mut tree = match PackTree::load(src) {
        Ok(t) => t,
        Err(e) => {
            diags.push(Diag::new(Code::DepInvalid, None, e.to_string()));
            return failed(diags);
        }
    };
    if tree.remove(MANIFEST_MISNAMED).is_some() {
        diags.push(Diag::new(
            Code::ManifestInvalid,
            Some(MANIFEST_MISNAMED),
            format!("the manifest must be named `{MANIFEST}`"),
        ));
    }
    // No manifest means no deps; `@` references are still resolved (and so reported).
    let manifest = match tree.get(MANIFEST) {
        None => Manifest { deps: Vec::new() },
        Some(bytes) => match parse_manifest(bytes, src, &mut diags) {
            Some(m) => m,
            None => return failed(diags),
        },
    };

    stack.push(canon);
    let mut loaded = Vec::new();
    for dep in &manifest.deps {
        let path = match &dep.source {
            DepSource::Path(p) => p,
            DepSource::Url { .. } => {
                diags.push(Diag::new(
                    Code::DepFetchFailed,
                    None,
                    format!(
                        "[dep {}] remote dependencies are not supported yet",
                        dep.alias
                    ),
                ));
                continue;
            }
        };
        let dep_tree = if !path.exists() {
            diags.push(Diag::new(
                Code::DepNotFound,
                None,
                format!(
                    "[dep {}] dependency path not found: {}",
                    dep.alias,
                    path.display()
                ),
            ));
            continue;
        } else if path.is_dir() && path.join(MANIFEST).is_file() {
            let r = build_inner(path, stack);
            let bad = r.diags.has_errors();
            prefixed(&dep.alias, r.diags, &mut diags);
            if bad {
                continue;
            }
            r.tree
        } else {
            match PackTree::load(path) {
                Ok(t) => t,
                Err(e) => {
                    let what = match &e {
                        TreeError::Invalid { .. } => "invalid dependency",
                        TreeError::Io { .. } => "cannot read dependency",
                    };
                    diags.push(Diag::new(
                        Code::DepInvalid,
                        None,
                        format!("[dep {}] {what} {}: {e}", dep.alias, path.display()),
                    ));
                    continue;
                }
            }
        };
        loaded.push((dep.alias.clone(), dep_tree));
    }
    stack.pop();

    let mut out = tree;
    out.remove(MANIFEST);
    let parent_paths: BTreeSet<String> = out.paths().map(str::to_owned).collect();
    let mut vendored = Vec::new();
    for (alias, dep_tree) in &loaded {
        let mut scratch = Diagnostics::default();
        vendored.push(vendor(dep_tree, alias, &mut out, &mut scratch));
        prefixed(alias, scratch, &mut diags);
    }
    let index = DepIndex::new(vendored);
    resolve_parent(&mut out, &parent_paths, &index, &mut diags);
    // Only when nothing has failed yet, so refs already reported by resolve_parent
    // (or lost to a failed dep) are not double-reported.
    if !diags.has_errors() {
        check_leftovers(&out, &mut diags);
    }
    BuildResult { tree: out, diags }
}

fn is_ref(v: Option<&Value>) -> bool {
    v.and_then(Value::as_str)
        .is_some_and(|s| s.starts_with('@'))
}

fn check_leftovers(out: &PackTree, diags: &mut Diagnostics) {
    for path in out.paths() {
        let is_route = path == ROUTES;
        if !is_route && pipeline_id_of(path).is_none() {
            continue;
        }
        let mut scratch = Diagnostics::default();
        let Some(doc) = out
            .get(path)
            .and_then(|b| yaml::parse(b, path, &mut scratch))
        else {
            continue;
        };
        let mut report = |what: String| {
            diags.push(Diag::new(
                Code::LeftoverRef,
                Some(path),
                format!("unresolved reference left in output: {what}"),
            ));
        };
        if is_route {
            for r in doc
                .get("routes")
                .and_then(Value::as_sequence)
                .into_iter()
                .flatten()
            {
                if is_ref(r.get("pipeline")) {
                    report(format!(
                        "route pipeline {}",
                        r["pipeline"].as_str().unwrap_or("")
                    ));
                }
            }
            continue;
        }
        for f in doc
            .get("functions")
            .and_then(Value::as_sequence)
            .into_iter()
            .flatten()
        {
            let id = f.get("id").and_then(Value::as_str);
            if id == Some(PLACEHOLDER_ID) {
                report(PLACEHOLDER_ID.to_owned());
                continue;
            }
            for (fid, site, _) in STRUCTURED {
                if id != Some(fid) {
                    continue;
                }
                let v = site.iter().try_fold(f, |v, k| v.get(*k));
                if is_ref(v) {
                    report(v.and_then(Value::as_str).unwrap_or("").to_owned());
                }
            }
        }
    }
}
