"""Test that eth_createAccessList lowers a huge gas to the RPC gas cap."""

import logging

import flexitest

from common.base_test import AlpenClientTest
from common.config.constants import ServiceType

logger = logging.getLogger(__name__)

# reth's default `--rpc.gascap`. The test nodes don't change it.
RPC_GAS_CAP = 50_000_000

# JUMPDEST PUSH0 JUMP: jumps back to 0 until the gas runs out.
LOOP_CODE = "0x5b5f56"
LOOP_ADDRESS = "0x000000000000000000000000000000000000c0de"


@flexitest.register
class TestCreateAccessListGasCap(AlpenClientTest):
    """A call with `gas` near `u64::MAX` runs at the RPC gas cap.

    reth doesn't apply `--rpc.gascap` to eth_createAccessList. Without the node's own
    clamp, the EVM's per-tx cap rejects the request with "intrinsic gas too high".
    """

    def __init__(self, ctx: flexitest.InitContext):
        ctx.set_env("alpen_ee")

    def main(self, ctx):
        rpc = self.get_service(ServiceType.AlpenSequencer).create_rpc()

        result = rpc.eth_createAccessList(
            {"to": LOOP_ADDRESS, "gas": hex(2**64 - 1)},
            "latest",
            {LOOP_ADDRESS: {"code": LOOP_CODE}},
        )

        gas_used = int(result["gasUsed"], 16)
        logger.info(f"eth_createAccessList: gasUsed={gas_used}, error={result.get('error')}")
        assert result.get("error"), "the loop should run out of gas"
        assert gas_used == RPC_GAS_CAP, (
            f"expected the call to stop at {RPC_GAS_CAP}, got {gas_used}"
        )
        return True
