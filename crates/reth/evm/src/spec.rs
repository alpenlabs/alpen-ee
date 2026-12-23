//! The EVM spec type: the rules one Alpen EVM runs.

use alpen_params::AlpenSpecId;
use revm_primitives::hardfork::SpecId;

/// The rules an Alpen EVM runs: the Ethereum fork and the Alpen spec version.
///
/// reth only hands EVM creation the spec type of the
/// [`EvmEnv`](reth_evm::EvmEnv), so the Alpen version has to travel inside it. Several
/// versions can run one fork, so the fork alone does not say which Alpen rules apply.
///
/// It converts into the [`SpecId`] of its fork, which is all revm and reth read from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AlpenEvmSpec {
    fork: SpecId,
    version: AlpenSpecId,
}

impl AlpenEvmSpec {
    /// Creates the spec of `version`, running the Ethereum fork `fork`.
    ///
    /// `fork` must be the fork of `version`'s chain spec. Only
    /// [`AlpenEvmConfig`](crate::config::AlpenEvmConfig) pairs them, from the same chain spec.
    pub const fn new(fork: SpecId, version: AlpenSpecId) -> Self {
        Self { fork, version }
    }

    /// Returns the Ethereum fork.
    pub const fn fork(&self) -> SpecId {
        self.fork
    }

    /// Returns the Alpen spec version.
    pub const fn version(&self) -> AlpenSpecId {
        self.version
    }
}

/// reth needs a default spec, but nothing executes under it: every env Alpen builds comes
/// from [`AlpenEvmConfig`](crate::config::AlpenEvmConfig), which sets both parts. The
/// default pairs revm's default fork with the newest Alpen version.
impl Default for AlpenEvmSpec {
    fn default() -> Self {
        Self::new(SpecId::default(), AlpenSpecId::latest())
    }
}

impl From<AlpenEvmSpec> for SpecId {
    fn from(spec: AlpenEvmSpec) -> Self {
        spec.fork
    }
}
