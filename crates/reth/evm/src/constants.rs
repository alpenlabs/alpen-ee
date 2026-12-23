use revm::primitives::{address, Address};

/// Custom PrecompileId for the Bridgeout precompile contract.
pub const BRIDGEOUT_PRECOMPILE_ID: &str = "alpen-bridgeout-precompile";

/// The address for the Schnorr precompile contract.
pub const SCHNORR_PRECOMPILE_ADDRESS: Address =
    address!("5400000000000000000000000000000000000002");

/// Custom PrecompileId for the Schnorr precompile contract.
pub const SCHNORR_PRECOMPILE_PRECOMPILE_ID: &str = "alpen-schnorr-precompile";

/// The address of the SLH-DSA-SHA2-128s verification precompile, the one Circle's Arc chain
/// uses for the same precompile.
pub const SLH_DSA_PRECOMPILE_ADDRESS: Address =
    address!("1800000000000000000000000000000000000004");

/// Custom PrecompileId for the SLH-DSA-SHA2-128s verification precompile.
pub const SLH_DSA_PRECOMPILE_ID: &str = "alpen-slh-dsa-precompile";
