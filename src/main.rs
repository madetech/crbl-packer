use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use clap::{Parser, Subcommand};
use crbl_packer::build_pack;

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
        /// Pack source directory
        src: PathBuf,
        /// Output .crbl path
        #[arg(short, long)]
        out: PathBuf,
        /// Also write the expanded pack tree into this directory
        #[arg(long)]
        out_dir: Option<PathBuf>,
        /// Treat warnings as errors (nothing is written)
        #[arg(long)]
        deny_warnings: bool,
    },
    /// Validate a pack source without writing anything
    Check {
        /// Pack source directory
        src: PathBuf,
        /// Treat warnings as errors
        #[arg(long)]
        deny_warnings: bool,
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
    let (src, out, out_dir, deny) = match cli.command {
        Command::Build {
            src,
            out,
            out_dir,
            deny_warnings,
        } => (src, Some(out), out_dir, deny_warnings),
        Command::Check { src, deny_warnings } => (src, None, None, deny_warnings),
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
