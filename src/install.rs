//! `crbl-packer install`: pin a GitHub release `.crbl` as a `url` + `sha256` dependency.

use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, bail};

use crate::fetch;
use crate::github::{self, RepoRef};
use crate::layout::{MANIFEST, MANIFEST_MISNAMED};
use crate::manifest::valid_alias;
use crate::manifest_edit::{Upsert, upsert_url_dep};
use crate::tree::PackTree;

pub struct InstallArgs {
    pub alias: String,
    pub repo: RepoRef,
    pub asset: Option<String>,
    /// Pack source directory whose manifest is edited.
    pub src: PathBuf,
    /// GitHub API base URL.
    pub api: String,
    /// Sent to the GitHub API only.
    pub token: Option<String>,
    pub cache_dir: Option<PathBuf>,
}

/// Resolves, downloads, verifies and pins the release asset. Returns the lines to print.
/// Nothing is written unless every step succeeds.
pub fn install(args: &InstallArgs) -> anyhow::Result<Vec<String>> {
    let alias = &args.alias;
    if !valid_alias(alias) {
        bail!("invalid alias '{alias}'");
    }
    if !args.src.is_dir() {
        bail!("{} is not a directory", args.src.display());
    }
    if args.src.join(MANIFEST_MISNAMED).exists() {
        bail!("rename {MANIFEST_MISNAMED} to {MANIFEST} first");
    }
    let manifest = args.src.join(MANIFEST);
    let existing = match std::fs::read_to_string(&manifest) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("reading {}", manifest.display())),
    };

    let agent = fetch::agent();
    let release = github::fetch_release(&agent, &args.api, &args.repo, args.token.as_deref())
        .map_err(anyhow::Error::msg)?;
    let asset =
        github::choose_asset(&release, args.asset.as_deref()).map_err(anyhow::Error::msg)?;
    let bytes = fetch::download(&agent, &asset.url, None, None).map_err(anyhow::Error::msg)?;
    let sha = fetch::sha256_hex(&bytes);

    let mut lines = Vec::new();
    let published =
        github::published_checksums(&agent, &release, asset).map_err(anyhow::Error::msg)?;
    for (source, h) in &published {
        if *h != sha {
            bail!(
                "checksum mismatch: {source} says {h}, but {} hashes to {sha}",
                asset.name
            );
        }
    }
    if published.is_empty() {
        lines.push(format!(
            "note: no published checksum found for {}",
            asset.name
        ));
    }

    PackTree::from_crbl_bytes(&bytes, std::path::Path::new(&asset.name))
        .map_err(|e| anyhow::anyhow!("{} is not a valid .crbl: {e}", asset.name))?;
    if let Some(dir) = &args.cache_dir {
        fetch::store(dir, &sha, &bytes)
            .with_context(|| format!("writing to cache {}", dir.display()))?;
    }

    let (text, how) =
        upsert_url_dep(existing.as_deref(), alias, &asset.url, &sha).map_err(anyhow::Error::msg)?;
    let mut out = tempfile::NamedTempFile::new_in(&args.src)
        .with_context(|| format!("writing {}", manifest.display()))?;
    // Keep the existing file's permissions; a new manifest is 0644 (temp files are 0600).
    let perms = match std::fs::metadata(&manifest) {
        Ok(m) => Some(m.permissions()),
        Err(_) => new_file_permissions(),
    };
    if let Some(p) = perms {
        out.as_file()
            .set_permissions(p)
            .with_context(|| format!("writing {}", manifest.display()))?;
    }
    out.write_all(text.as_bytes())
        .and_then(|_| out.as_file().sync_all())
        .with_context(|| format!("writing {}", manifest.display()))?;
    out.persist(&manifest)
        .with_context(|| format!("writing {}", manifest.display()))?;

    if how == (Upsert::Replaced { was_path: true }) {
        lines.push(format!("note: replaced path dependency {alias}"));
    }
    lines.push(format!(
        "installed {alias}: {} {} sha256:{sha}",
        args.repo, asset.name
    ));
    Ok(lines)
}

#[cfg(unix)]
fn new_file_permissions() -> Option<std::fs::Permissions> {
    use std::os::unix::fs::PermissionsExt;
    Some(std::fs::Permissions::from_mode(0o644))
}

#[cfg(not(unix))]
fn new_file_permissions() -> Option<std::fs::Permissions> {
    None
}
