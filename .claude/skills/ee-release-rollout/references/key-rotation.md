# P6. Key rotation (EE STF VK update, same spec version)

Needed when the release's account program ID for the live spec version differs from the
key OL holds. The agent prepares and checks; **humans sign and broadcast**. The signing
mechanics (tool install, signer configs) are in the Notion runbook *Alpen EE upgrade to
v0.5.0-rc.1 and V2 rotation*.

## Gate

Read the admin config from `strata-ol-values.yaml` (`alpen_administrator` signers and
threshold, `ee_stf_vk_update` delay, `max_seqno_gap`).

- P3, P4, P5 (both restarts) done; P5 snapshot `completed`.
- Two of the three Alpen Administrator signers online; someone to fund the commit and
  reveal txs.

## Steps

1. **Seqno** = last + 1, counted per role (Alpen Administrator). Confirm from the ASM
   runner logs that nobody used it since the last rotation. Without kubectl, query Loki
   for `queued admin update for delayed enactment` on one ASM runner pod, a few days per
   query (long ranges time out and load Loki). A burst of old update_ids at one moment
   is a replay after a resync, not new actions. With kubectl:
   `kubectl --context <ctx> -n <bridge ns> logs <asm-runner pod> --since=72h | grep 'queued admin update' | grep 'Alpen Administrator'`
2. **Predicate:** `<network>-alpen-acct.predicate` from the release, the whole
   `Sp1Groth16:<hex>` string. Its sha256 must equal the one recorded in P2.
3. **Tool:** alpen `strata-test-cli` from branch `feat/admin-tx-multisig-cli` (the
   released one has only a single `--admin-xpriv`). The agent can build it, since
   printing the message needs no key:
   `git clone --depth 1 -b feat/admin-tx-multisig-cli https://github.com/alpenlabs/alpen && cargo build --release -p strata-test-cli`
   (a few minutes wall clock). Check it first by reprinting the previous rotation's
   message (its seqno and predicate) and comparing the digest with the recorded one.
   **Signing message:**
   `strata-test-cli print-signing-message --update ee-stf-vk --network <signet|…> --seq-no <N> --predicate "$(cat <predicate file>)"`.
   Post it with its digest where the signers can see it.
4. **Signatures:** two signers run `sign-admin-action` and post pubkey and base64
   signature.
5. **Backup cancel** at N+1, signed right after it's queued (its target is the
   `update_id` in the queued log line), and kept.
6. **Dry run** `create-ee-predicate-update` with `--signers-config` (threshold met),
   then **broadcast**. Record the commit and reveal txids.
7. Reveal output 0 is `6a08 414c504e 00 1f`.
8. ASM logs `queued admin update … tx_type=EE STF VK Update role=Alpen Administrator activation_height=<H> delay=<d>`.

## After enactment (P7)

- `enacted queued admin update update_id=<id>` and `new EE predicate key`, whose
  SHA-256 equals the signed predicate hash.
- The next OL epoch delivers it (`applied epoch to ee state`), which can take ~50 min.
- **The gate needs no logs.** The public OL RPC
  `strata_getSnarkAccountStateByTag ["<EE account>", "latest"]` returns `update_vk` and
  `seq_no`. `update_vk` must equal the predicate file byte for byte, and sha256 of its hex
  key bytes must equal the signed Predicate Hash. Note `seq_no` when the new key first
  shows. OL checks every update against the live key, so once `scripts/ol-ee-updates.sh`
  shows higher seq_nos in confirmed epochs, the new program's proofs are accepted: P6
  passes. The txids, `update_id` and enactment time are nice to record, not required.
- Block building does **not** stop. If it does, the new program isn't resident: P5
  restart 2.
- The batch that took the rotation is accepted with the old key; the next one is proved
  by the new program and accepted.

Before enactment, the rollback is to broadcast the signed cancel. After it, the only way
back is another rotation; fix forward.
