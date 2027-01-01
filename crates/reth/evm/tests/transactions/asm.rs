//! A small assembler for the contracts the cases need.

use alloy_primitives::{Address, Bytes, U256};

pub(crate) const ADD: u8 = 0x01;
pub(crate) const BALANCE: u8 = 0x31;
pub(crate) const ORIGIN: u8 = 0x32;
pub(crate) const BLOBHASH: u8 = 0x49;
pub(crate) const BLOBBASEFEE: u8 = 0x4a;
pub(crate) const POP: u8 = 0x50;
pub(crate) const MLOAD: u8 = 0x51;
pub(crate) const MSTORE: u8 = 0x52;
pub(crate) const SLOAD: u8 = 0x54;
pub(crate) const SSTORE: u8 = 0x55;
pub(crate) const TSTORE: u8 = 0x5d;
pub(crate) const LOG1: u8 = 0xa1;
pub(crate) const CREATE: u8 = 0xf0;
pub(crate) const CALL: u8 = 0xf1;
pub(crate) const CALLCODE: u8 = 0xf2;
pub(crate) const RETURN: u8 = 0xf3;
pub(crate) const DELEGATECALL: u8 = 0xf4;
pub(crate) const CREATE2: u8 = 0xf5;
pub(crate) const STATICCALL: u8 = 0xfa;
pub(crate) const REVERT: u8 = 0xfd;
pub(crate) const INVALID: u8 = 0xfe;
pub(crate) const SELFDESTRUCT: u8 = 0xff;
pub(crate) const JUMP: u8 = 0x56;
const JUMPDEST: u8 = 0x5b;
const CODECOPY: u8 = 0x39;
const RETURNDATASIZE: u8 = 0x3d;
const RETURNDATACOPY: u8 = 0x3e;

/// Code under construction.
#[derive(Clone, Default)]
pub(crate) struct Code(Vec<u8>);

impl Code {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn op(mut self, opcode: u8) -> Self {
        self.0.push(opcode);
        self
    }

    /// Pushes `value` with the shortest instruction, `PUSH0` for zero.
    pub(crate) fn push(mut self, value: impl TryInto<U256>) -> Self {
        let value = value.try_into().ok().expect("value fits a word");
        let bytes = value.to_be_bytes_trimmed_vec();
        self.0.push(0x5f + bytes.len() as u8);
        self.0.extend(bytes);
        self
    }

    pub(crate) fn push_address(mut self, address: Address) -> Self {
        self.0.push(0x73);
        self.0.extend(address);
        self
    }

    pub(crate) fn sstore(self, slot: u64, value: u64) -> Self {
        self.push(value).push(slot).op(SSTORE)
    }

    /// Stores the word on top of the stack in `slot`.
    pub(crate) fn store_top(self, slot: u64) -> Self {
        self.push(slot).op(SSTORE)
    }

    /// Calls `to` with `kind`, forwarding `gas`, with `input_len` bytes of memory as the input.
    /// Leaves the call's success on the stack. Only `CALL` and `CALLCODE` send `value`.
    pub(crate) fn call(self, kind: u8, to: Address, value: U256, gas: u64, input_len: u64) -> Self {
        let code = self.push(0).push(0).push(input_len).push(0);
        let code = if matches!(kind, CALL | CALLCODE) {
            code.push(value)
        } else {
            code
        };
        code.push_address(to).push(gas).op(kind)
    }

    /// Copies `data` to the start of memory.
    pub(crate) fn mstore(mut self, data: &[u8]) -> Self {
        for (index, chunk) in data.chunks(32).enumerate() {
            let mut word = [0; 32];
            word[..chunk.len()].copy_from_slice(chunk);
            self = self
                .push(U256::from_be_bytes(word))
                .push(index as u64 * 32)
                .op(MSTORE);
        }
        self
    }

    /// Deploys a contract with `init_code` and leaves its address on the stack.
    pub(crate) fn create(self, init_code: &[u8], value: u64) -> Self {
        self.mstore(init_code)
            .push(init_code.len() as u64)
            .push(0)
            .push(value)
            .op(CREATE)
    }

    /// Ends the call with what the last inner call returned.
    pub(crate) fn return_inner_output(self) -> Self {
        self.op(RETURNDATASIZE)
            .push(0)
            .push(0)
            .op(RETURNDATACOPY)
            .op(RETURNDATASIZE)
            .push(0)
            .op(RETURN)
    }

    pub(crate) fn revert(self) -> Self {
        self.push(0).push(0).op(REVERT)
    }

    /// Loops until the gas is gone.
    pub(crate) fn burn_all_gas(mut self) -> Self {
        let start = self.0.len() as u64;
        self.0.push(JUMPDEST);
        self.push(start).op(JUMP)
    }

    pub(crate) fn build(self) -> Bytes {
        self.0.into()
    }
}

/// Init code that deploys `runtime`.
pub(crate) fn deploy(runtime: &[u8]) -> Bytes {
    // PUSH2 len, DUP1, PUSH1 offset, PUSH0, CODECOPY, PUSH0, RETURN
    let len = (runtime.len() as u16).to_be_bytes();
    let mut code = vec![
        0x61, len[0], len[1], 0x80, 0x60, 0x0a, 0x5f, CODECOPY, 0x5f, RETURN,
    ];
    code.extend_from_slice(runtime);
    code.into()
}
