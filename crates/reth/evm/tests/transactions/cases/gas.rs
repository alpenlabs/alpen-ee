//! Gas limits, refunds and the cap on the DA fee.

use alloy_consensus::TxEip1559;
use alpen_params::AlpenSpecId;

use crate::{
    asm::Code,
    case::{
        call, Account, Case,
        Status::{Halt, Rejected, Success},
        BASE_FEE, BLOCK_GAS_LIMIT, DA_RATE, FUNDS, GAS_PRICE, MISSING, ONE_BTC, SENDER, TARGET,
    },
};

const TRANSFER_GAS: u64 = 21_000;

/// The highest gas limit of a transaction from Osaka on, by EIP-7825.
const OSAKA_GAS_CAP: u64 = 1 << 24;

/// What a DA fee for a transfer costs in gas: the sender, the receiver and the fee recipient at
/// 65 bytes each.
const TRANSFER_DA_GAS: u64 = (3 * 65 * DA_RATE).div_ceil(GAS_PRICE);

pub(crate) fn cases() -> Vec<Case> {
    let transfer = |name, gas_limit| {
        Case::new(name).tx(
            SENDER.tx(TxEip1559 {
                gas_limit,
                value: ONE_BTC,
                ..call(MISSING)
            }),
            Success,
        )
    };
    let gas_limit = |name, gas_limit, status| {
        Case::new(name)
            .account(
                SENDER.address(),
                Account::default().with_balance(FUNDS * FUNDS),
            )
            .tx(
                SENDER.tx(TxEip1559 {
                    gas_limit,
                    ..call(MISSING)
                }),
                status,
            )
    };
    let since_osaka = [AlpenSpecId::V1, AlpenSpecId::V2];
    vec![
        Case::new("out of gas")
            .contract(TARGET, Code::new().burn_all_gas().build())
            .tx(
                SENDER.tx(TxEip1559 {
                    value: ONE_BTC,
                    ..call(TARGET)
                }),
                Halt("out of gas"),
            ),
        Case::new("refund")
            .account(
                TARGET,
                Account::contract(Code::new().sstore(0, 0).build()).with_slot(0, 1),
            )
            .tx(SENDER.tx(call(TARGET)), Success),
        // More than a fifth of the used gas, so part of the refund is lost.
        Case::new("capped refund")
            .account(
                TARGET,
                Account::contract(Code::new().sstore(0, 0).sstore(1, 0).sstore(2, 0).build())
                    .with_slot(0, 1)
                    .with_slot(1, 1)
                    .with_slot(2, 1),
            )
            .tx(SENDER.tx(call(TARGET)), Success),
        // The unused gas is enough for the DA fee only with the refund.
        Case::new("refund pays the da fee")
            .account(
                TARGET,
                Account::contract(Code::new().sstore(0, 0).build()).with_slot(0, 1),
            )
            .tx(
                SENDER.tx(TxEip1559 {
                    gas_limit: 26_100,
                    ..call(TARGET)
                }),
                Success,
            ),
        // Data costs more by the floor of EIP-7623 than by the gas the call uses.
        Case::new("calldata floor").tx(
            SENDER.tx(TxEip1559 {
                input: vec![1; 1_000].into(),
                ..call(MISSING)
            }),
            Success,
        ),
        // The refund cannot bring the gas below the floor.
        Case::new("refund below the calldata floor")
            .account(
                TARGET,
                (0..5).fold(
                    Account::contract(
                        (0..5)
                            .fold(Code::new(), |code, slot| code.sstore(slot, 0))
                            .build(),
                    ),
                    |account, slot| account.with_slot(slot, 1),
                ),
            )
            .tx(
                SENDER.tx(TxEip1559 {
                    input: vec![1; 1_000].into(),
                    ..call(TARGET)
                }),
                Success,
            ),
        // The maximum fee cuts the priority fee, and the capped DA fee is worth less too.
        Case::new("capped da fee at the maximum fee").tx(
            SENDER.tx(TxEip1559 {
                gas_limit: TRANSFER_GAS + TRANSFER_DA_GAS / 2,
                max_fee_per_gas: u128::from(BASE_FEE + BASE_FEE / 2),
                value: ONE_BTC,
                ..call(MISSING)
            }),
            Success,
        ),
        transfer("da fee without unused gas", TRANSFER_GAS),
        transfer("capped da fee", TRANSFER_GAS + TRANSFER_DA_GAS / 2),
        transfer("da fee one gas short", TRANSFER_GAS + TRANSFER_DA_GAS - 1),
        transfer("da fee just covered", TRANSFER_GAS + TRANSFER_DA_GAS),
        gas_limit("gas limit at the osaka cap", OSAKA_GAS_CAP, Success),
        gas_limit(
            "gas limit above the osaka cap",
            OSAKA_GAS_CAP + 1,
            Rejected("gas limit above cap"),
        )
        .versions(&since_osaka),
        // The block has less gas left than the second transaction may use.
        gas_limit(
            "gas limit above what the block has left",
            OSAKA_GAS_CAP,
            Halt("out of gas"),
        )
        .versions(&since_osaka)
        .contract(MISSING, Code::new().burn_all_gas().build())
        .tx(
            SENDER.tx(TxEip1559 {
                nonce: 1,
                gas_limit: OSAKA_GAS_CAP,
                ..call(TARGET)
            }),
            Success,
        ),
        // Before Osaka a transaction can ask for more gas than the block has, up to four times
        // the block's limit. The unused gas pays for its DA.
        gas_limit("gas limit above the block's", BLOCK_GAS_LIMIT + 1, Success)
            .versions(&[AlpenSpecId::V0]),
        gas_limit(
            "gas limit at four times the block's",
            4 * BLOCK_GAS_LIMIT,
            Success,
        )
        .versions(&[AlpenSpecId::V0]),
        gas_limit(
            "gas limit above four times the block's",
            4 * BLOCK_GAS_LIMIT + 1,
            Rejected("gas limit above cap"),
        )
        .versions(&[AlpenSpecId::V0]),
    ]
}
