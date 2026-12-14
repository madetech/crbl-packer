use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use clap::{Parser, Subcommand};
use crbl_packer::build_pack;
use crbl_packer::fetch::default_cache_dir;
use crbl_packer::github::{API_ENV, DEFAULT_API, parse_repo_ref, parse_repo_spec};
use crbl_packer::install::{AddArgs, InstallArgs};

#[derive(Parser)]
#[command(
    version,
    about = "Build a flat Cribl .crbl from a pack source with dependency packs"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Build a .crbl from a pack source directory
    Build {
        /// Pack source directory (omit to build every pack in the workspace into dist/)
        #[arg(requires = "out")]
        src: Option<PathBuf>,
        /// Output .crbl path
        #[arg(short, long, requires = "src")]
        out: Option<PathBuf>,
        /// Also write the expanded pack tree into this directory
        #[arg(long, requires = "src")]
        out_dir: Option<PathBuf>,
        /// Build only this workspace pack (no stale cleanup in dist/)
        #[arg(long, conflicts_with = "src")]
        pack: Option<String>,
        /// Treat warnings as errors (nothing is written)
        #[arg(long)]
        deny_warnings: bool,
    },
    /// Validate a pack source without writing anything
    Check {
        /// Pack source directory (omit to check every pack in the workspace)
        src: Option<PathBuf>,
        /// Check only this workspace pack
        #[arg(long, conflicts_with = "src")]
        pack: Option<String>,
        /// Treat warnings as errors
        #[arg(long)]
        deny_warnings: bool,
    },
    /// Adopt the current directory as a workspace root
    Init {
        /// Directory holding the packs (default: packs/, else the one directory that has packs)
        #[arg(long)]
        packs: Option<String>,
    },
    /// Create an empty pack in the workspace's packs directory
    New {
        /// Pack name (also its directory name)
        name: String,
    },
    /// Pin a GitHub release .crbl as a dependency of a workspace pack
    Add {
        /// Alias to add the dependency under
        alias: String,
        /// GitHub repository, optionally at a release tag (default: latest release)
        #[arg(value_name = "OWNER/REPO[@TAG]")]
        repo: String,
        /// Workspace pack to edit (default: the pack containing the current directory)
        #[arg(long)]
        pack: Option<String>,
        /// Release asset to use when the release has more than one .crbl
        #[arg(long)]
        asset: Option<String>,
    },
    /// Remove a dependency from a workspace pack
    Remove {
        /// Alias of the dependency to remove
        alias: String,
        /// Workspace pack to edit (default: the pack containing the current directory)
        #[arg(long)]
        pack: Option<String>,
    },
    /// Rename a workspace pack: its directory, package.json and path dependencies on it
    Rename {
        /// Current pack name
        old: String,
        /// New pack name
        new: String,
    },
    /// Change the alias of a dependency, and every reference to it in the pack
    Realias {
        /// Current alias
        old: String,
        /// New alias
        new: String,
        /// Workspace pack to edit (default: the pack containing the current directory)
        #[arg(long)]
        pack: Option<String>,
    },
    /// Move GitHub release dependencies to the newest release in their tag series
    Upgrade {
        /// Only upgrade the dependency with this alias
        alias: Option<String>,
        /// Only upgrade this workspace pack (default: the pack containing the current
        /// directory, else every pack)
        #[arg(long)]
        pack: Option<String>,
    },
    /// Pin a GitHub release .crbl as a url + sha256 dependency in crbl-packer.yml
    #[command(hide = true)]
    Install {
        /// Alias to install the dependency under
        alias: String,
        /// GitHub release to install from
        #[arg(value_name = "OWNER/REPO@TAG")]
        repo: String,
        /// Release asset to use when the release has more than one .crbl
        #[arg(long)]
        asset: Option<String>,
        /// Pack source directory whose crbl-packer.yml is edited
        #[arg(default_value = ".")]
        src: PathBuf,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(1)
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    let (src, out, out_dir, pack, deny, is_build) = match cli.command {
        Command::Build {
            src,
            out,
            out_dir,
            pack,
            deny_warnings,
        } => (src, out, out_dir, pack, deny_warnings, true),
        Command::Check {
            src,
            pack,
            deny_warnings,
        } => (src, None, None, pack, deny_warnings, false),
        Command::Init { packs } => {
            let root = std::env::current_dir().context("reading the current directory")?;
            for line in crbl_packer::workspace::init(&root, packs.as_deref())? {
                println!("{line}");
            }
            return Ok(ExitCode::SUCCESS);
        }
        Command::New { name } => {
            let cwd = std::env::current_dir().context("reading the current directory")?;
            let ws = crbl_packer::workspace::find(&cwd)?;
            let name = crbl_packer::workspace::ask_underscore(
                &name,
                std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
                &mut std::io::stdin().lock(),
                &mut std::io::stderr(),
            )?;
            println!("{}", crbl_packer::workspace::new_pack(&ws, &name)?);
            return Ok(ExitCode::SUCCESS);
        }
        Command::Add {
            alias,
            repo,
            pack,
            asset,
        } => return add(alias, &repo, pack.as_deref(), asset),
        Command::Remove { alias, pack } => {
            let (name, dir) = select_pack(pack.as_deref())?;
            println!("{}", crbl_packer::install::remove(&dir, &name, &alias)?);
            return Ok(ExitCode::SUCCESS);
        }
        Command::Rename { old, new } => {
            let cwd = std::env::current_dir().context("reading the current directory")?;
            let ws = crbl_packer::workspace::find(&cwd)?;
            let (out, err) = crbl_packer::workspace::rename_pack(&ws, &old, &new)?;
            for line in out {
                println!("{line}");
            }
            for line in err {
                eprintln!("{line}");
            }
            return Ok(ExitCode::SUCCESS);
        }
        Command::Realias { old, new, pack } => {
            let (name, dir) = select_pack(pack.as_deref())?;
            for line in crbl_packer::realias::realias(&dir, &name, &old, &new)? {
                println!("{line}");
            }
            return Ok(ExitCode::SUCCESS);
        }
        Command::Upgrade { alias, pack } => return upgrade(alias.as_deref(), pack.as_deref()),
        Command::Install {
            alias,
            repo,
            asset,
            src,
        } => return install(alias, &repo, asset, src),
    };
    let Some(src) = src else {
        return workspace_run(pack.as_deref(), deny, is_build);
    };
    let outputs = [("-o", out.as_deref()), ("--out-dir", out_dir.as_deref())];
    for (flag, path) in outputs {
        if let Some(path) = path {
            reject_inside(&src, flag, path)?;
        }
    }
    let result = build_pack(&src);
    for line in result.diags.sorted_lines() {
        eprintln!("{line}");
    }
    if result.diags.has_errors() || (deny && result.diags.has_warnings()) {
        return Ok(ExitCode::from(1));
    }
    if let Some(out) = out {
        write_outputs(&result.tree, &out, out_dir.as_deref())?;
        println!("wrote {}", out.display());
    }
    Ok(ExitCode::SUCCESS)
}

fn workspace_run(pack: Option<&str>, deny: bool, is_build: bool) -> anyhow::Result<ExitCode> {
    use crbl_packer::workspace;
    let cwd = std::env::current_dir().context("reading the current directory")?;
    let ws = workspace::find(&cwd)?;
    // Without --pack the whole workspace is covered, even from inside a member.
    let selected = match pack {
        Some(_) => ws.select(pack, &cwd, false)?,
        None => None,
    };
    let prune = selected.is_none();
    let members = match selected {
        Some(m) => vec![m],
        None => ws.members()?,
    };
    let opts = crbl_packer::BuildOptions {
        cache_dir: default_cache_dir(),
    };
    let (built, diags) = workspace::build_members(&ws, &members, &opts);
    for line in diags.sorted_lines() {
        eprintln!("{line}");
    }
    if diags.has_errors() || (deny && diags.has_warnings()) {
        return Ok(ExitCode::from(1));
    }
    if !is_build {
        return Ok(ExitCode::SUCCESS);
    }
    if members.is_empty() {
        println!("no packs in {}/", ws.packs_rel);
    }
    for line in workspace::write_dist(&ws, &built, prune)? {
        println!("{line}");
    }
    Ok(ExitCode::SUCCESS)
}

/// The workspace pack to edit: `--pack`, else the one containing the cwd, else the only one.
fn select_pack(pack: Option<&str>) -> anyhow::Result<(String, PathBuf)> {
    let cwd = std::env::current_dir().context("reading the current directory")?;
    let ws = crbl_packer::workspace::find(&cwd)?;
    let m = ws.select(pack, &cwd, true)?.context("no pack selected")?;
    Ok((m.name, m.dir))
}

fn add(
    alias: String,
    repo: &str,
    pack: Option<&str>,
    asset: Option<String>,
) -> anyhow::Result<ExitCode> {
    let (owner, repo, tag) = parse_repo_spec(repo).map_err(anyhow::Error::msg)?;
    let (_, src) = select_pack(pack)?;
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let args = AddArgs {
        alias,
        owner,
        repo,
        tag,
        asset,
        src,
        api: env(API_ENV).unwrap_or_else(|| DEFAULT_API.to_owned()),
        token: env("GITHUB_TOKEN"),
        cache_dir: default_cache_dir(),
    };
    for line in crbl_packer::install::add(&args)? {
        println!("{line}");
    }
    Ok(ExitCode::SUCCESS)
}

fn upgrade(alias: Option<&str>, pack: Option<&str>) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("reading the current directory")?;
    let ws = crbl_packer::workspace::find(&cwd)?;
    let packs = match ws.select(pack, &cwd, false)? {
        Some(m) => vec![m],
        None => ws.members()?,
    };
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let ctx = crbl_packer::install::PinCtx {
        agent: crbl_packer::fetch::agent(),
        cache_dir: default_cache_dir(),
    };
    let api = env(API_ENV).unwrap_or_else(|| DEFAULT_API.to_owned());
    let (lines, failed) =
        crbl_packer::upgrade::upgrade(&ctx, &api, env("GITHUB_TOKEN").as_deref(), &packs, alias);
    for line in lines {
        if line.starts_with("error:") {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
    }
    Ok(ExitCode::from(u8::from(failed)))
}

fn install(
    alias: String,
    repo: &str,
    asset: Option<String>,
    src: PathBuf,
) -> anyhow::Result<ExitCode> {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let args = InstallArgs {
        alias,
        repo: parse_repo_ref(repo).map_err(anyhow::Error::msg)?,
        asset,
        src,
        api: env(API_ENV).unwrap_or_else(|| DEFAULT_API.to_owned()),
        token: env("GITHUB_TOKEN"),
        cache_dir: default_cache_dir(),
    };
    for line in crbl_packer::install::install(&args)? {
        println!("{line}");
    }
    Ok(ExitCode::SUCCESS)
}

/// `p` made absolute and canonical even if it does not exist yet: the deepest existing
/// ancestor is canonicalised and the missing components are appended.
fn resolve(p: &Path) -> anyhow::Result<PathBuf> {
    let abs = std::path::absolute(p).with_context(|| format!("resolving {}", p.display()))?;
    let mut base = abs.as_path();
    let mut missing = Vec::new();
    loop {
        if let Ok(c) = base.canonicalize() {
            return Ok(missing.iter().rev().fold(c, |acc, m| acc.join(m)));
        }
        match (base.file_name(), base.parent()) {
            (Some(name), Some(parent)) => {
                missing.push(name.to_owned());
                base = parent;
            }
            _ => return Ok(abs),
        }
    }
}

/// Refuses an output path inside `src`, which the next build would pack.
fn reject_inside(src: &Path, flag: &str, path: &Path) -> anyhow::Result<()> {
    let Ok(src_canon) = src.canonicalize() else {
        return Ok(()); // the build reports an unreadable source
    };
    if resolve(path)?.starts_with(&src_canon) {
        anyhow::bail!(
            "{flag} {} is inside the source directory {}; it would be packed into the next build",
            path.display(),
            src.display()
        );
    }
    Ok(())
}

fn write_outputs(
    tree: &crbl_packer::tree::PackTree,
    out: &Path,
    out_dir: Option<&Path>,
) -> anyhow::Result<()> {
    if let Some(dir) = out_dir {
        tree.write_dir(dir)
            .with_context(|| format!("writing {}", dir.display()))?;
    }
    tree.write_crbl(out)
        .with_context(|| format!("writing {}", out.display()))?;
    Ok(())
}
