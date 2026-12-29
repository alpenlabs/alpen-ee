#!/usr/bin/env bash
set -euo pipefail

RPC_ENDPOINT=""
FORK="Osaka"
RPC_CHAIN_ID="2892"
RPC_SEED_KEY="0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80"
TX_WAIT_TIMEOUT="120"
EEST_REPO="https://github.com/ethereum/execution-specs"
EEST_REV="391d8a05d5cb182542ac7e7330c858b6ee03f990" # tests@v21.0.3
CHECKOUT_DIR="execution-specs"
PLUGIN_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/eest"
PYTEST_ARGS_STRING=""

die() {
    echo "$*" >&2
    exit 1
}

while (($#)); do
    case "$1" in
        --rpc-endpoint) RPC_ENDPOINT="${2:?}"; shift 2 ;;
        --fork) FORK="${2:?}"; shift 2 ;;
        --rpc-chain-id) RPC_CHAIN_ID="${2:?}"; shift 2 ;;
        --rpc-seed-key) RPC_SEED_KEY="${2:?}"; shift 2 ;;
        --tx-wait-timeout) TX_WAIT_TIMEOUT="${2:?}"; shift 2 ;;
        --repo) EEST_REPO="${2:?}"; shift 2 ;;
        --rev) EEST_REV="${2:?}"; shift 2 ;;
        --checkout-dir) CHECKOUT_DIR="${2:?}"; shift 2 ;;
        --pytest-args) PYTEST_ARGS_STRING="${2:?}"; shift 2 ;;
        *) die "unknown argument: $1" ;;
    esac
done

[[ -n "${RPC_ENDPOINT}" ]] || die "--rpc-endpoint is required"

WORKSPACE_DIR="$(pwd)"
[[ "${CHECKOUT_DIR}" == /* ]] || CHECKOUT_DIR="${WORKSPACE_DIR}/${CHECKOUT_DIR}"

if ! command -v uv >/dev/null 2>&1; then
    curl -LsSf https://astral.sh/uv/install.sh | sh
    export PATH="${HOME}/.local/bin:${PATH}"
fi

[[ -d "${CHECKOUT_DIR}/.git" ]] || git init -q "${CHECKOUT_DIR}"
cd "${CHECKOUT_DIR}"
git fetch -q --depth 1 "${EEST_REPO}" "${EEST_REV}"
git checkout -qf --detach FETCH_HEAD
# Upstream fails tests that fund an account and then never send from it. Drop this
# once https://github.com/ethereum/execution-specs has the fix.
git apply "${PLUGIN_DIR}/unused-eoa-funding.patch"

# EEST refuses to sync with a uv older than this.
uv tool run --from 'uv>=0.13.4' uv sync --frozen --python 3.12 --package ethereum-execution-testing

PYTEST_ARGS=()
if [[ -n "${PYTEST_ARGS_STRING}" ]]; then
    mapfile -t PYTEST_ARGS < <(python3 -c 'import shlex,sys; print("\n".join(shlex.split(sys.argv[1])))' "${PYTEST_ARGS_STRING}")
fi

export PYTHONPATH="${PLUGIN_DIR}${PYTHONPATH:+:${PYTHONPATH}}"
# Fees are fixed because EEST otherwise bids 1.5x what the node suggests, and the
# node bases its suggestion on those bids. In a long run that climbs until every
# transaction breaks the node's 1 ETH fee cap.
execute_remote() {
    # tests/ported_static is 6,400 more tests that this job has never run.
    .venv/bin/execute remote \
        -p alpen_eest \
        -m state_test \
        --ignore=tests/ported_static \
        "--fork=${FORK}" \
        "--chain-id=${RPC_CHAIN_ID}" \
        "--rpc-endpoint=${RPC_ENDPOINT}" \
        "--rpc-seed-key=${RPC_SEED_KEY}" \
        "--tx-wait-timeout=${TX_WAIT_TIMEOUT}" \
        --default-max-fee-per-gas=1000000000 \
        --default-max-priority-fee-per-gas=1 \
        "$@"
}

# Fails if a skip matches no test. Always covers the whole suite, because a
# subset from --pytest-args would make every other skip look stale.
execute_remote --collect-only -q -n 0 >eest-collect.log 2>&1 || { tail -n 40 eest-collect.log; exit 1; }

execute_remote -n 4 -v "${PYTEST_ARGS[@]}"
