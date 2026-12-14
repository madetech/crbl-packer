//! In-memory pack file model plus directory / `.crbl` (de)serialisation.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;
use flate2::{Compression, GzBuilder};

#[derive(Debug, thiserror::Error)]
pub enum TreeError {
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("{path}: not a valid .crbl: {reason}")]
    Invalid { path: PathBuf, reason: String },
}

/// Files of a pack: forward-slash relative paths (no `./`) to bytes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PackTree {
    files: BTreeMap<String, Vec<u8>>,
}

fn io_err(path: &Path) -> impl FnOnce(io::Error) -> TreeError + '_ {
    move |source| TreeError::Io {
        path: path.to_path_buf(),
        source,
    }
}

impl PackTree {
    pub fn new() -> Self {
        Self::default()
    }

    /// Directory -> `from_dir`, anything else -> `from_crbl`.
    pub fn load(path: &Path) -> Result<Self, TreeError> {
        if path.is_dir() {
            Self::from_dir(path)
        } else {
            Self::from_crbl(path)
        }
    }

    /// Reads all files under `path`, skipping dot-entries at any depth (`.git/`, `.github/`,
    /// `.gitignore`, `.DS_Store`, ...).
    pub fn from_dir(path: &Path) -> Result<Self, TreeError> {
        let mut tree = Self::new();
        walk(path, "", &mut tree)?;
        Ok(tree)
    }

    /// Reads a `.crbl` (gzipped tar). Directory entries are skipped and
    /// archive metadata (mtime, mode) is ignored.
    pub fn from_crbl(path: &Path) -> Result<Self, TreeError> {
        let data = std::fs::read(path).map_err(io_err(path))?;
        Self::from_crbl_bytes(&data, path)
    }

    /// Reads a `.crbl` already in memory; `path` names it in errors.
    pub fn from_crbl_bytes(data: &[u8], path: &Path) -> Result<Self, TreeError> {
        let invalid = |reason: String| TreeError::Invalid {
            path: path.to_path_buf(),
            reason,
        };
        let mut tree = Self::new();
        let mut archive = tar::Archive::new(GzDecoder::new(data));
        let entries = archive.entries().map_err(|e| invalid(e.to_string()))?;
        for entry in entries {
            let mut entry = entry.map_err(|e| invalid(e.to_string()))?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let name = entry
                .path()
                .map_err(|e| invalid(e.to_string()))?
                .to_string_lossy()
                .replace('\\', "/");
            let name = name.trim_start_matches("./").to_owned();
            if !is_safe_rel(&name) {
                return Err(invalid(format!("unsafe entry path {name:?}")));
            }
            let mut bytes = Vec::new();
            entry
                .read_to_end(&mut bytes)
                .map_err(|e| invalid(e.to_string()))?;
            tree.files.insert(name, bytes);
        }
        Ok(tree)
    }

    pub fn get(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path).map(Vec::as_slice)
    }

    pub fn insert(&mut self, path: impl Into<String>, bytes: Vec<u8>) -> Option<Vec<u8>> {
        self.files.insert(path.into(), bytes)
    }

    pub fn remove(&mut self, path: &str) -> Option<Vec<u8>> {
        self.files.remove(path)
    }

    pub fn contains(&self, path: &str) -> bool {
        self.files.contains_key(path)
    }

    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }

    pub fn write_dir(&self, path: &Path) -> io::Result<()> {
        for rel in self.files.keys() {
            if !is_safe_rel(rel) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("unsafe path {rel:?}"),
                ));
            }
        }
        for (rel, bytes) in &self.files {
            let target = path.join(rel);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(target, bytes)?;
        }
        Ok(())
    }

    /// Deterministic gzipped tar mirroring Cribl's export layout: root-level
    /// entries, a directory entry for every parent dir, sorted by path.
    pub fn to_crbl_bytes(&self) -> io::Result<Vec<u8>> {
        // path -> Some(bytes) for files, None for directories
        let mut entries: BTreeMap<&str, Option<&[u8]>> = BTreeMap::new();
        let mut dirs: BTreeSet<&str> = BTreeSet::new();
        for (p, b) in &self.files {
            entries.insert(p, Some(b));
            for (i, _) in p.match_indices('/') {
                dirs.insert(&p[..i]);
            }
        }
        for d in dirs {
            entries.entry(d).or_insert(None);
        }

        let gz = GzBuilder::new()
            .mtime(0)
            .write(Vec::new(), Compression::default());
        let mut builder = tar::Builder::new(gz);
        for (path, content) in entries {
            let mut h = tar::Header::new_gnu();
            h.set_mtime(0);
            h.set_uid(0);
            h.set_gid(0);
            h.set_username("")?;
            h.set_groupname("")?;
            match content {
                Some(bytes) => {
                    h.set_entry_type(tar::EntryType::Regular);
                    h.set_mode(0o644);
                    h.set_size(bytes.len() as u64);
                    builder.append_data(&mut h, path, bytes)?;
                }
                None => {
                    h.set_entry_type(tar::EntryType::Directory);
                    h.set_mode(0o755);
                    h.set_size(0);
                    builder.append_data(&mut h, path, io::empty())?;
                }
            }
        }
        builder.into_inner()?.finish()
    }

    /// Writes to a sibling temp file, then renames over `path`.
    pub fn write_crbl(&self, path: &Path) -> io::Result<()> {
        let bytes = self.to_crbl_bytes()?;
        let mut tmp_name = path
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?
            .to_os_string();
        tmp_name.push(".tmp");
        let tmp = path.with_file_name(tmp_name);
        let result = std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, path));
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }
}

/// True if `rel` is a non-empty relative path with only normal components.
fn is_safe_rel(rel: &str) -> bool {
    !rel.is_empty()
        && Path::new(rel)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

fn walk(dir: &Path, prefix: &str, tree: &mut PackTree) -> Result<(), TreeError> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(io_err(dir))?
        .collect::<Result<_, _>>()
        .map_err(io_err(dir))?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let rel = format!("{prefix}{name}");
        if path.is_dir() {
            walk(&path, &format!("{rel}/"), tree)?;
        } else {
            let bytes = std::fs::read(&path).map_err(io_err(&path))?;
            tree.files.insert(rel, bytes);
        }
    }
    Ok(())
}
