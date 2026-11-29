# P2. Release (alpen-ee)

The source of truth is alpen-ee `docs/releasing.md` and `.github/scripts/release.py`.
Read both at the target commit; this page covers what bit us.

## Choose the tag

`release.py branch` (the *Check tag's branch* step of `release.yml`) decides whether
CI builds anything:

| Tag | Accepted on | Condition |
| --- | --- | --- |
| `vX.Y.0-<suffix>` (first rcs) | `main` | `releases/vX.Y.x` doesn't exist yet |
| any other tag of the line | `releases/vX.Y.x` | the branch exists and contains the commit |

If the check fails, the workflow publishes nothing. Read the script at the target
commit before tagging, because its rules can change.

- **Cutting a release branch:** `git push origin <commit>:refs/heads/releases/vX.Y.x`.
  From then on, the line's fixes arrive by cherry-pick PR only.
- **Fix to a released line:** merge to `main` first, then open a PR to the release
  branch with `git cherry-pick -x <sha>`. The branch ruleset requires a PR, one
  code-owner approval and green lint, docs, unit and functional checks.
  **Pick open security bumps from `main` with it** (for example a lockfile bump for a
  RUSTSEC advisory), or `cargo-audit` fails on the branch.
- Tag annotated, on the branch tip after the merge:
  `git tag -a vX.Y.Z <sha> -m vX.Y.Z && git push origin vX.Y.Z`.

## CI runs and approvals

| Run | Trigger | Approval |
| --- | --- | --- |
| `Release` (`release.yml`): guests per network → GitHub Release → S3 copy | tag push | `sp1-artifacts` environment for the S3 copy |
| `CI — Build and Push Images` (`ci-build.yml`) | `gh workflow run ci-build.yml --ref main -f ref=<tag>` | `prod` environment |

```
STOP — human: someone with approval rights on alpenlabs/alpen-ee environments
Do:     approve `prod` on <image run URL> and `sp1-artifacts` on <release run URL>
Check:  agent watches both runs to success
Reply:  "approved"
```

Find runs with `gh run list -R alpenlabs/alpen-ee --limit 5` and wait for one with
`gh run watch <id>`. Pending approvals:
`gh api repos/alpenlabs/alpen-ee/actions/runs/<id>/pending_deployments --jq '.[].environment.name'`.

## Record the outputs

```bash
scripts/release-assets.sh <tag> <network>   # sha256 of ELFs, predicate, params; program ID
scripts/image-digest.sh <sha7>              # index digest on public ECR
```

- **Image:** `public.ecr.aws/alpenlabs/alpen:<sha7>@sha256:<index digest>`. Use the
  index digest (`imagetools inspect`), not a per-platform manifest digest from the
  build log. The private ECR has the same tag.
- **S3 prefix:** `elfs/alpen-ee/<commit8>-<params-sha8>`. Take it from the S3 copy
  job's log, not by guessing:
  `gh api repos/alpenlabs/alpen-ee/actions/jobs/<job id>/logs | grep -o 's3://[^ ]*' | sort -u`.
  Networks with identical params share a prefix (testnet and mainnet often do).
- **Params:** if `<network>-alpen-params.json` has the same hash as the deployed
  params, only code changed. If not, P1 must explain every changed field.
- **Program ID** changed vs the live one → P6 (key rotation) is needed for that spec
  version. The release body lists the account program ID per network.
