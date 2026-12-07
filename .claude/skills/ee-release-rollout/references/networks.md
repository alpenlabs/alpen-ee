# Networks

Facts the procedure needs per cluster. Re-check the app files before relying on the
sync policy; it changes during rollouts.

## staging-v2

| Item | Value |
| --- | --- |
| params | alpen-ee `params/staging.json`; deployed copy deployments `clusters/staging-v2/values/alpen-params.yaml` |
| Sequencer | `alpen-client-ee` (ns `rollup`), **auto-sync + selfHeal** |
| FN-1 | `alpen-client-ee-fullnode` (ns `rollup`), **auto-sync + selfHeal**, public read path |
| FN-2 | `alpen-client-ee-fullnode-2` (ns `rollup`), manual |
| FN-3 (canary) | `alpen-client-ee-fullnode-3` (ns `rollup-edge`), manual, not in the public read path |
| Values | deployments `clusters/staging-v2/values/alpen-client-ee*-values.yaml`, shared `alpen-fullnode-config.yaml`, `alpen-params.yaml` |
| Argo / Grafana | `argocd.staging.testnet.alpenlabs.dev`, `grafana.staging.testnet.alpenlabs.dev` (Cloudflare Access, no VPN) |
| Loki | datasource uid `P8E80F9AEF21F6940`; labels `k8s_namespace_name`, `k8s_pod_name`, `k8s_container_name`, `service_name` |
| kubectl | context `staging-v2`, AWS profile `engineer-staging-v2`; the EKS API is IP-allowlisted. The AWS API (EBS) works from anywhere. |
| Public EE RPC | `https://alpen.staging.testnet.alpenlabs.dev` |
| Public OL RPC | `https://strata.staging.testnet.alpenlabs.dev` (`strata_getChainStatus`, `strata_getSnarkAccountStateByTag ["01"*32, tag]`, `strata_getAccountEpochSummary`) |
| Explorer API | `https://explorer.staging.testnet.alpenlabs.dev/api/v2` |
| Checkpoints | `https://checkpoints-api.staging.testnet.alpenlabs.dev/api/checkpoints?p=1` |
| Esplora | `https://esplora.staging.testnet.alpenlabs.dev` |
| Spec boundaries | first V1 block 1,410,241; first V2 block 1,862,612 |

## testnet-prod (agent read-only)

| Item | Value |
| --- | --- |
| params | alpen-ee `params/testnet.json` |
| EE apps | `alpen-client-ee`, `alpen-client-ee-fullnode-1` … `-4` (ns `rollup`), all manual sync |
| Canary candidate | TBD: a fullnode not behind the public RPC |
| Grafana / Loki uid, public endpoints, spec boundaries | TBD: fill in before the first testnet run |

## mainnet-prod (agent read-only)

| Item | Value |
| --- | --- |
| params | alpen-ee `params/mainnet.json` |
| EE apps | `alpen-client-ee`, `alpen-client-ee-fullnode-1` … `-3` (ns `rollup`), all manual sync |
| Canary candidate | TBD |
| Grafana / Loki uid, public endpoints, spec boundaries | TBD |

Scripts take the network name and read these values from `scripts/networks.env`. Keep
the two in step.
