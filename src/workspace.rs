//! Workspace root discovery and pack selection.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

use crate::build::{BuildOptions, BuildResult, build_pack_with};
use crate::diag::{Code, Diag, Diagnostics};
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

/// Immediate subdirectories of `dir` holding a `package.json` (dot-dirs skipped), sorted by name.
fn list_members(dir: &Path) -> Result<Vec<Member>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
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
        list_members(&dir)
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

/// Adopt `root` as a workspace. Returns the lines to print; writes nothing on error.
pub fn init(root: &Path, packs: Option<&str>) -> Result<Vec<String>> {
    let manifest = root.join(MANIFEST);
    if manifest.exists() {
        let text = std::fs::read_to_string(&manifest)
            .with_context(|| format!("reading {}", manifest.display()))?;
        return match parse_root(&text).map_err(|e| anyhow!("{}: {e}", manifest.display()))? {
            Some(packs) => Ok(vec![format!("already initialised (packs: {packs})")]),
            None => bail!("./{MANIFEST} is a pack manifest, not a workspace root"),
        };
    }
    if root.join("package.json").exists() {
        bail!("this directory is a pack (package.json); run init at the repository root");
    }
    let canon = root
        .canonicalize()
        .with_context(|| format!("cannot read {}", root.display()))?;
    if let Some(ws) = canon.parent().and_then(|p| find(p).ok()) {
        bail!("already inside the workspace at {}", ws.root.display());
    }

    let packs = match packs {
        Some(p) => {
            let p = p.trim_end_matches('/').to_string();
            if !root.join(&p).is_dir() {
                bail!("--packs {p}: no such directory");
            }
            p
        }
        None if root.join(DEFAULT_PACKS).is_dir() => DEFAULT_PACKS.to_string(),
        None => {
            let mut holders = Vec::new();
            for entry in
                std::fs::read_dir(root).with_context(|| format!("reading {}", root.display()))?
            {
                let path = entry?.path();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if name.starts_with('.')
                    || matches!(name, DIST | "node_modules" | "target")
                    || !path.is_dir()
                {
                    continue;
                }
                if !list_members(&path)?.is_empty() {
                    holders.push(name.to_string());
                }
            }
            holders.sort();
            match holders.as_slice() {
                [] => DEFAULT_PACKS.to_string(),
                [one] => one.clone(),
                _ => bail!(
                    "several directories hold packs ({}); pass --packs <dir>",
                    holders.join(", ")
                ),
            }
        }
    };
    let text = if packs == DEFAULT_PACKS {
        "workspace: {}\n".to_string()
    } else {
        format!("workspace:\n  packs: {packs}\n")
    };
    // Validates the directory name (relative, no `..`) before anything is written.
    parse_root(&text).map_err(|e| anyhow!("--packs {packs}: {e}"))?;

    let gitignore = root.join(".gitignore");
    let mut gitignore_existed = true;
    let existing = match std::fs::read_to_string(&gitignore) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            gitignore_existed = false;
            String::new()
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", gitignore.display())),
    };
    let ignored = existing
        .lines()
        .any(|l| matches!(l.trim(), "dist" | "dist/" | "/dist" | "/dist/"));

    // Everything is validated; now write. The root file goes last (it is what makes the
    // repository a workspace) and earlier writes are undone if a later step fails.
    let packs_dir = root.join(&packs);
    let created_packs = !packs_dir.exists();
    let wrote = (|| -> Result<()> {
        if created_packs {
            std::fs::create_dir_all(&packs_dir)
                .with_context(|| format!("creating {}", packs_dir.display()))?;
        }
        if !ignored {
            let mut updated = existing.clone();
            if !updated.is_empty() && !updated.ends_with('\n') {
                updated.push('\n');
            }
            updated.push_str("dist/\n");
            std::fs::write(&gitignore, updated)
                .with_context(|| format!("writing {}", gitignore.display()))?;
        }
        std::fs::write(&manifest, text).with_context(|| format!("writing {}", manifest.display()))
    })();
    if let Err(e) = wrote {
        if !ignored {
            if gitignore_existed {
                let _ = std::fs::write(&gitignore, &existing);
            } else {
                let _ = std::fs::remove_file(&gitignore);
            }
        }
        if created_packs {
            let _ = std::fs::remove_dir_all(&packs_dir);
        }
        return Err(e);
    }
    let members = list_members(&packs_dir)?;

    let n = members.len();
    let mut line = format!(
        "initialised workspace (packs: {packs}, {n} pack{}",
        if n == 1 { "" } else { "s" }
    );
    if n > 0 {
        let names: Vec<_> = members.iter().map(|m| m.name.as_str()).collect();
        line.push_str(": ");
        line.push_str(&names.join(", "));
    }
    line.push(')');
    Ok(vec![line])
}

pub struct Built {
    pub member: Member,
    pub result: BuildResult,
}

/// Builds each member in memory. Diagnostics carry paths relative to the workspace root.
pub fn build_members(
    ws: &Workspace,
    members: &[Member],
    opts: &BuildOptions,
) -> (Vec<Built>, Diagnostics) {
    let mut built = Vec::new();
    let mut diags = Diagnostics::default();
    for member in members {
        let prefix = format!("{}/{}", ws.packs_rel, member.name);
        let mut result = build_pack_with(&member.dir, opts);
        for d in std::mem::take(&mut result.diags.items) {
            let file = match &d.file {
                Some(f) => format!("{prefix}/{f}"),
                None => prefix.clone(),
            };
            diags.push(Diag::new(d.code, Some(&file), d.message));
        }
        if let Some(name) = package_name(&member.dir)
            && name != member.name
        {
            diags.push(Diag::new(
                Code::PackNameMismatch,
                Some(&format!("{prefix}/package.json")),
                format!(
                    "package.json name '{name}' differs from directory name '{}'",
                    member.name
                ),
            ));
        }
        built.push(Built {
            member: member.clone(),
            result,
        });
    }
    (built, diags)
}

/// The string `name` in `<dir>/package.json`, if it can be read.
fn package_name(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value.get("name")?.as_str().map(str::to_owned)
}

/// Writes every pack to `dist/<name>.crbl`: all temp files first, renames only once every
/// write has succeeded. With `prune`, other `*.crbl` regular files directly in `dist/` go.
/// Refuses a symlinked `dist/` and a target that exists but is not a regular file.
pub fn write_dist(ws: &Workspace, built: &[Built], prune: bool) -> Result<Vec<String>> {
    let dist = ws.dist_dir();
    if std::fs::symlink_metadata(&dist).is_ok_and(|m| m.file_type().is_symlink()) {
        bail!("{DIST}/ is a symlink; crbl-packer owns {DIST}/ and will not write through it");
    }
    for b in built {
        let file = format!("{}.crbl", b.member.name);
        match std::fs::symlink_metadata(dist.join(&file)) {
            Ok(m) if !m.file_type().is_file() => {
                bail!("{DIST}/{file} exists but is not a regular file; remove it and build again")
            }
            _ => {}
        }
    }
    std::fs::create_dir_all(&dist).with_context(|| format!("creating {DIST}/"))?;
    let mut staged = Vec::new();
    for b in built {
        let bytes = b
            .result
            .tree
            .to_crbl_bytes()
            .with_context(|| format!("packing {}", b.member.name))?;
        let mut tmp = tempfile::NamedTempFile::new_in(&dist)
            .with_context(|| format!("writing {DIST}/{}.crbl", b.member.name))?;
        // NamedTempFile is 0600; match the 0644 a plain single-pack build produces.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tmp.as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o644))
                .with_context(|| format!("writing {DIST}/{}.crbl", b.member.name))?;
        }
        std::io::Write::write_all(&mut tmp, &bytes)
            .with_context(|| format!("writing {DIST}/{}.crbl", b.member.name))?;
        staged.push((b.member.name.as_str(), tmp));
    }
    let mut lines = Vec::new();
    let mut written = Vec::new();
    for (name, tmp) in staged {
        let file = format!("{name}.crbl");
        let f = tmp
            .persist(dist.join(&file))
            .map_err(|e| e.error)
            .with_context(|| format!("writing {DIST}/{file}"))?;
        written.push(file_id(&f.metadata()?));
        lines.push(format!("wrote {DIST}/{file}"));
    }
    if prune {
        let keep: Vec<String> = built
            .iter()
            .map(|b| format!("{}.crbl", b.member.name))
            .collect();
        for entry in std::fs::read_dir(&dist).with_context(|| format!("reading {DIST}/"))? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".crbl") || !entry.file_type()?.is_file() || keep.contains(&name) {
                continue;
            }
            // On a case-insensitive filesystem `A.crbl` may be the `a.crbl` just written.
            let id = file_id(&entry.metadata()?);
            let same = match id {
                Some(_) => written.contains(&id),
                None => keep.iter().any(|k| k.eq_ignore_ascii_case(&name)),
            };
            if !same {
                std::fs::remove_file(entry.path())
                    .with_context(|| format!("removing {DIST}/{name}"))?;
            }
        }
    }
    Ok(lines)
}

/// (device, inode) where the platform has them.
#[cfg(unix)]
fn file_id(m: &std::fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((m.dev(), m.ino()))
}

#[cfg(not(unix))]
fn file_id(_: &std::fs::Metadata) -> Option<(u64, u64)> {
    None
}

/// Files of an empty pack, as (path relative to the pack, contents).
pub fn scaffold(name: &str) -> Vec<(&'static str, String)> {
    vec![
        (
            "package.json",
            format!(
                "{{\"name\": \"{name}\", \"version\": \"0.1.0\", \"displayName\": \"{name}\", \"description\": \"\"}}\n"
            ),
        ),
        (
            "default/pipelines/route.yml",
            "id: default\nroutes: []\n".to_owned(),
        ),
    ]
}

/// Creates an empty pack `name` in the packs directory; returns the line to print.
/// For a pack name with `-`, offer the same name with `_` (a JavaScript identifier, like the
/// vendored names built from it). On a terminal, ask (default yes; no answer keeps the name).
/// Without one, keep the name and print a hint.
pub fn ask_underscore(
    name: &str,
    interactive: bool,
    input: &mut dyn std::io::BufRead,
    err: &mut dyn std::io::Write,
) -> Result<String> {
    let suggested = name.replace('-', "_");
    if suggested == name || !crate::manifest::valid_alias(&suggested) {
        return Ok(name.to_owned());
    }
    if !interactive {
        writeln!(
            err,
            "hint: prefer `_` to `-` in pack names, for example {suggested}"
        )?;
        return Ok(name.to_owned());
    }
    write!(err, "{name} has `-`; use {suggested} instead? [Y/n] ")?;
    err.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 {
        writeln!(err)?;
        return Ok(name.to_owned());
    }
    Ok(match answer.trim().to_ascii_lowercase().as_str() {
        "" | "y" | "yes" => suggested,
        _ => name.to_owned(),
    })
}

fn invalid_name(name: &str) -> String {
    format!(
        "invalid pack name {name:?}: use lowercase letters, digits, '-' and '_', starting and ending with a letter or digit, without '__'"
    )
}

pub fn new_pack(ws: &Workspace, name: &str) -> Result<String> {
    if !crate::manifest::valid_alias(name) {
        bail!(invalid_name(name));
    }
    let dir = ws.packs_dir().join(name);
    if dir.exists() {
        bail!("{}/{name} already exists", ws.packs_rel);
    }
    for (rel, contents) in scaffold(name) {
        let path = dir.join(rel);
        let parent = path.parent().expect("scaffold paths have a parent");
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
        std::fs::write(&path, contents).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(format!("created {}/{name}", ws.packs_rel))
}

/// `package.json` text with `name` set to `new`, and `displayName` too if it was `old`. Edits
/// the text, so the layout stays; errors if the result is not exactly that change.
pub fn renamed_package_json(text: &str, old: &str, new: &str) -> Result<String> {
    let by_hand = || anyhow!("cannot edit package.json; set its name to {new} by hand");
    let parse = |t: &str| serde_json::from_str::<serde_json::Value>(t).map_err(|_| by_hand());
    let mut want = parse(text)?;
    let obj = want.as_object_mut().ok_or_else(by_hand)?;
    obj.insert("name".into(), new.into());
    let display = obj.get("displayName").and_then(|v| v.as_str()) == Some(old);
    if display {
        obj.insert("displayName".into(), new.into());
    }
    let field = |key: &str| {
        regex::Regex::new(&format!(r#""{key}"(\s*:\s*)"[^"\\]*""#)).expect("valid regex")
    };
    let mut out = field("name")
        .replacen(text, 1, format!(r#""name"${{1}}"{new}""#))
        .into_owned();
    if display {
        out = field("displayName")
            .replacen(&out, 1, format!(r#""displayName"${{1}}"{new}""#))
            .into_owned();
    }
    if parse(&out)? != want {
        return Err(by_hand());
    }
    Ok(out)
}

/// Renames the workspace pack `old` to `new`: its directory, its `package.json`, and the `path`
/// of each other pack's dependency on it. Writes nothing on error. Returns the lines to print
/// on stdout and on stderr.
pub fn rename_pack(ws: &Workspace, old: &str, new: &str) -> Result<(Vec<String>, Vec<String>)> {
    let members = ws.members()?;
    let Some(m) = members.iter().find(|m| m.name == old) else {
        bail!("no pack named {old} in {}/", ws.packs_rel);
    };
    if !crate::manifest::valid_alias(new) {
        bail!(invalid_name(new));
    }
    let to = ws.packs_dir().join(new);
    if to.exists() {
        bail!("{}/{new} already exists", ws.packs_rel);
    }
    let read =
        |p: &Path| std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()));

    // (path, old text, new text, path to show)
    let mut writes: Vec<(PathBuf, String, String, String)> = Vec::new();
    let pj = m.dir.join("package.json");
    let pj_text = read(&pj)?;
    let pj_new = renamed_package_json(&pj_text, old, new)?;
    writes.push((pj, pj_text, pj_new, String::new()));

    let target = m.dir.canonicalize().unwrap_or_else(|_| m.dir.clone());
    for other in members.iter().filter(|o| o.name != old) {
        let path = other.dir.join(MANIFEST);
        if !path.is_file() {
            continue;
        }
        let text = read(&path)?;
        let mut scratch = Diagnostics::default();
        // An empty base keeps each path as written.
        let Some(manifest) =
            crate::manifest::parse_manifest(text.as_bytes(), Path::new(""), &mut scratch)
        else {
            continue;
        };
        let mut out = text.clone();
        for dep in &manifest.deps {
            let crate::manifest::DepSource::Path(raw) = &dep.source else {
                continue;
            };
            let resolved = other.dir.join(raw);
            if resolved.canonicalize().ok().as_ref() != Some(&target) {
                continue;
            }
            let moved = raw.with_file_name(new);
            let moved = moved
                .to_str()
                .context("path is not UTF-8")?
                .replace('\\', "/");
            out = crate::manifest_edit::set_dep_path(&out, &dep.alias, &moved)
                .map_err(|e| anyhow!("{}/{}/{MANIFEST}: {e}", ws.packs_rel, other.name))?;
        }
        if out != text {
            let shown = format!("{}/{}/{MANIFEST}", ws.packs_rel, other.name);
            writes.push((path, text, out, shown));
        }
    }

    let undo = |n: usize| {
        for (p, old_text, _, _) in &writes[..n] {
            let _ = std::fs::write(p, old_text);
        }
    };
    for (i, (p, _, new_text, _)) in writes.iter().enumerate() {
        if let Err(e) = std::fs::write(p, new_text) {
            undo(i);
            return Err(e).with_context(|| format!("writing {}", p.display()));
        }
    }
    if let Err(e) = std::fs::rename(&m.dir, &to) {
        undo(writes.len());
        return Err(e).with_context(|| format!("moving {} to {}", m.dir.display(), to.display()));
    }

    let mut out = vec![format!("renamed {old} to {new}")];
    out.extend(
        writes
            .iter()
            .filter(|w| !w.3.is_empty())
            .map(|w| format!("  changed {}", w.3)),
    );
    let mut err = vec![format!(
        "warning: Cribl identifies a pack by its name. After you deploy {new}, Cribl has a new pack: remove {old} from Cribl and change what refers to it"
    )];
    if ws.dist_dir().join(format!("{old}.crbl")).exists() {
        err.push(format!("note: build removes {DIST}/{old}.crbl"));
    }
    Ok((out, err))
}
