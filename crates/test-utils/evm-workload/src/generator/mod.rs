//! Builds a workload on a throwaway reth database.
//!
//! Blocks are built with the sequencer's EVM config and stamped with
//! the spec version of the workload. Each
//! block's witness, state changes and accessed-state record come from the same
//! functions the node uses, and the range witness comes from the production
//! extractor.

mod accounts;
mod chain;
mod contracts;
mod plan;
mod precompiles;
mod store;

use std::{fs, path::PathBuf};

use alpen_params::AlpenSpecId;
use clap::{Parser, ValueEnum};
use eyre::Context;
pub use plan::{generate, Config, Summary};
use tokio::task;
use tracing::info;
use tracing_subscriber::EnvFilter;

use crate::{
    workload_dir, MIXED_WORKLOAD, PRECOMPILES_WORKLOAD, V0_WORKLOAD, V1_WORKLOAD, V2_WORKLOAD,
    WORKLOAD_FILE,
};

/// File the human-readable summary is stored in, next to the workload.
pub const SUMMARY_FILE: &str = "summary.json";

/// The checked-in workloads, each with its own settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Preset {
    /// A hundred blocks of ordinary traffic.
    Mixed,
    /// Ten blocks that each call every precompile.
    Precompiles,
    /// A few blocks of V0.
    V0,
    /// A few blocks of V1, with delegated accounts.
    V1,
    /// A few blocks of V2, with delegated accounts.
    V2,
}

impl Preset {
    /// The directory name under `crates/test-utils/data/workloads/`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Mixed => MIXED_WORKLOAD,
            Self::Precompiles => PRECOMPILES_WORKLOAD,
            Self::V0 => V0_WORKLOAD,
            Self::V1 => V1_WORKLOAD,
            Self::V2 => V2_WORKLOAD,
        }
    }

    pub fn config(self) -> Config {
        match self {
            Self::Mixed => Config::default(),
            Self::Precompiles => Config::precompiles(),
            Self::V0 => Config::version(AlpenSpecId::V0),
            Self::V1 => Config::version(AlpenSpecId::V1),
            Self::V2 => Config::version(AlpenSpecId::V2),
        }
    }
}

/// Generates an EVM workload and stores it as a fixture.
#[derive(Debug, Parser)]
pub struct Args {
    /// Which checked-in workload to build.
    #[arg(long, value_enum, default_value_t = Preset::Mixed)]
    pub workload: Preset,

    /// Directory to store the workload in. Defaults to the checked-in
    /// workload's directory.
    #[arg(long)]
    pub out: Option<PathBuf>,

    /// Seeds the accounts and every random choice. Defaults to the
    /// workload's seed.
    #[arg(long)]
    pub seed: Option<u64>,

    /// Blocks in the stored range. Defaults to the workload's count.
    #[arg(long)]
    pub blocks: Option<usize>,
}

/// Runs the generator binary.
pub async fn run(args: Args) -> eyre::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();

    let out = args
        .out
        .unwrap_or_else(|| workload_dir(args.workload.name()));
    let mut config = args.workload.config();
    if let Some(seed) = args.seed {
        config.seed = seed;
    }
    if let Some(blocks) = args.blocks {
        config.blocks = blocks;
    }

    // The range witness extractor blocks on async store reads, which only
    // works off the runtime's worker threads.
    let (workload, summary) = task::spawn_blocking(move || generate(&config)).await??;

    workload
        .save(&out)
        .with_context(|| format!("store workload in {}", out.display()))?;
    let summary_json = serde_json::to_string_pretty(&summary)? + "\n";
    fs::write(out.join(SUMMARY_FILE), summary_json)?;

    let size = fs::metadata(out.join(WORKLOAD_FILE))?.len();
    info!(out = %out.display(), size, "stored workload");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Workload;

    /// Building a small workload again gives the checked-in bytes: the same
    /// blocks, witnesses and state diff.
    #[tokio::test]
    async fn small_workloads_are_reproducible() {
        for preset in [Preset::V0, Preset::V1, Preset::V2] {
            let (workload, _) = task::spawn_blocking(move || generate(&preset.config()))
                .await
                .unwrap()
                .unwrap();
            let stored = fs::read(workload_dir(preset.name()).join(WORKLOAD_FILE)).unwrap();
            let expected: Workload = bincode::deserialize(&stored).unwrap();
            for (index, block) in workload.blocks.iter().enumerate() {
                assert!(
                    expected.blocks.get(index).map(|block| &block.block_rlp)
                        == Some(&block.block_rlp),
                    "block {index} of the {} workload changed",
                    preset.name()
                );
            }
            assert!(
                bincode::serialize(&workload).unwrap() == stored,
                "the {} workload changed",
                preset.name()
            );
        }
    }
}
