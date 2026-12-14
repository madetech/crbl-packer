//! `crbl-packer install`: pin a GitHub release `.crbl` as a `url` + `sha256` dependency.

use std::io::Write;
use std::path::{Path, PathBuf};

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
    precheck(&args.src, alias)?;
    let ctx = PinCtx {
        agent: fetch::agent(),
        cache_dir: args.cache_dir.clone(),
    };
    let release = github::fetch_release(&ctx.agent, &args.api, &args.repo, args.token.as_deref())
        .map_err(anyhow::Error::msg)?;
    pin_release(
        &ctx,
        &args.src,
        alias,
        &args.repo,
        &release,
        args.asset.as_deref(),
    )
}

fn precheck(src: &Path, alias: &str) -> anyhow::Result<()> {
    if !valid_alias(alias) {
        bail!("invalid alias '{alias}'");
    }
    if !src.is_dir() {
        bail!("{} is not a directory", src.display());
    }
    if src.join(MANIFEST_MISNAMED).exists() {
        bail!("rename {MANIFEST_MISNAMED} to {MANIFEST} first");
    }
    Ok(())
}

pub struct AddArgs {
    pub alias: String,
    pub owner: String,
    pub repo: String,
    /// Release tag; `None` means the latest release.
    pub tag: Option<String>,
    pub asset: Option<String>,
    /// Pack source directory whose manifest is edited.
    pub src: PathBuf,
    pub api: String,
    pub token: Option<String>,
    pub cache_dir: Option<PathBuf>,
}

/// `crbl-packer add`: like `install`, but the tag may be omitted (latest release).
pub fn add(args: &AddArgs) -> anyhow::Result<Vec<String>> {
    precheck(&args.src, &args.alias)?;
    let ctx = PinCtx {
        agent: fetch::agent(),
        cache_dir: args.cache_dir.clone(),
    };
    let token = args.token.as_deref();
    let release = match &args.tag {
        Some(tag) => {
            let r = RepoRef {
                owner: args.owner.clone(),
                repo: args.repo.clone(),
                tag: tag.clone(),
            };
            github::fetch_release(&ctx.agent, &args.api, &r, token)
        }
        None => github::fetch_latest_release(&ctx.agent, &args.api, &args.owner, &args.repo, token),
    }
    .map_err(anyhow::Error::msg)?;
    let repo = RepoRef {
        owner: args.owner.clone(),
        repo: args.repo.clone(),
        tag: release.tag.clone(),
    };
    pin_release(
        &ctx,
        &args.src,
        &args.alias,
        &repo,
        &release,
        args.asset.as_deref(),
    )
}

/// `crbl-packer remove`: deletes `alias` from the manifest in `src` (pack `pack`).
pub fn remove(src: &Path, pack: &str, alias: &str) -> anyhow::Result<String> {
    if src.join(MANIFEST_MISNAMED).exists() {
        bail!("rename {MANIFEST_MISNAMED} to {MANIFEST} first");
    }
    let manifest = src.join(MANIFEST);
    let text = match std::fs::read_to_string(&manifest) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            bail!("{pack} has no {MANIFEST}")
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", manifest.display())),
    };
    let out = crate::manifest_edit::remove_dep(&text, alias).map_err(anyhow::Error::msg)?;
    write_manifest(src, &out)?;
    Ok(format!("removed {alias} from {pack}"))
}

pub struct PinCtx {
    pub agent: ureq::Agent,
    pub cache_dir: Option<PathBuf>,
}

/// Everything `install` does once the release is known: download, cross-check, validate,
/// cache, edit the manifest in `src` and write it. Returns the lines to print.
pub fn pin_release(
    ctx: &PinCtx,
    src: &Path,
    alias: &str,
    repo: &RepoRef,
    release: &github::Release,
    asset: Option<&str>,
) -> anyhow::Result<Vec<String>> {
    let manifest = src.join(MANIFEST);
    let existing = match std::fs::read_to_string(&manifest) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("reading {}", manifest.display())),
    };
    let agent = &ctx.agent;
    let asset = github::choose_asset(release, asset).map_err(anyhow::Error::msg)?;
    let bytes = fetch::download(agent, &asset.url, None, None).map_err(anyhow::Error::msg)?;
    let sha = fetch::sha256_hex(&bytes);

    let mut lines = Vec::new();
    let published =
        github::published_checksums(agent, release, asset).map_err(anyhow::Error::msg)?;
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

    PackTree::from_crbl_bytes(&bytes, Path::new(&asset.name))
        .map_err(|e| anyhow::anyhow!("{} is not a valid .crbl: {e}", asset.name))?;
    if let Some(dir) = &ctx.cache_dir {
        fetch::store(dir, &sha, &bytes)
            .with_context(|| format!("writing to cache {}", dir.display()))?;
    }

    let (text, how) =
        upsert_url_dep(existing.as_deref(), alias, &asset.url, &sha).map_err(anyhow::Error::msg)?;
    write_manifest(src, &text)?;

    if how == (Upsert::Replaced { was_path: true }) {
        lines.push(format!("note: replaced path dependency {alias}"));
    }
    lines.push(format!(
        "installed {alias}: {repo} {} sha256:{sha}",
        asset.name
    ));
    Ok(lines)
}

/// Atomically writes `dir`/crbl-packer.yml, keeping an existing file's permissions
/// (a new manifest is 0644; temp files are 0600).
pub(crate) fn write_manifest(dir: &Path, text: &str) -> anyhow::Result<()> {
    let manifest = dir.join(MANIFEST);
    let mut out = tempfile::NamedTempFile::new_in(dir)
        .with_context(|| format!("writing {}", manifest.display()))?;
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
    Ok(())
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
