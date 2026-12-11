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

fn write_outputs(
    tree: &crbl_packer::tree::PackTree,
    out: &Path,
    out_dir: Option<&Path>,
) -> anyhow::Result<()> {
    tree.write_crbl(out)
        .with_context(|| format!("writing {}", out.display()))?;
    if let Some(dir) = out_dir {
        tree.write_dir(dir)
            .with_context(|| format!("writing {}", dir.display()))?;
    }
    Ok(())
}
