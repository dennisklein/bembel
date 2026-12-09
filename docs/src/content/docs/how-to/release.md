---
title: Make a release
description: Set the version, push a tag, and let the release workflow publish the image, the chart, the binaries and the integration packages.
sidebar:
  order: 14
---

:::tip[What you learn]
Publish one version of Bembel from a tag `v<version>`. The workflow `.github/workflows/release.yml` does all publish steps.
:::

## Before you start

- You can merge to `main` and push tags.
- GitHub Actions can write packages of the repository. After the first release, set the packages `bembel` and `charts/bembel` to public.
- Versions follow SemVer: `1.4.0`, or `1.4.0-rc.1` for a pre-release.

## 1. Set the version

Write the version into these files, in one pull request:

| File | Key |
|---|---|
| `Cargo.toml` | `[workspace.package] version` |
| `deploy/helm/bembel/Chart.yaml` | `version` and `appVersion` (the default image tag) |
| `integrations/ansible/galaxy.yml` | `version` |
| `integrations/cinc/metadata.rb` | `version`, without the pre-release part |

For a new minor release, also write the event corpus of the release. The test `corpus` fails until it exists:

```sh
BEMBEL_CORPUS_WRITE=1 cargo test -p bembel-engine --test corpus
git add crates/engine/tests/corpus/
```

Run `cargo check` to update `Cargo.lock`. Then check the files:

```sh
deploy/release/check-version.sh 1.4.0
# check-version: all files hold 1.4.0
```

CI runs the same check on each pull request. Merge when CI passes.

## 2. Push the tag

```sh
git switch main && git pull
git tag --annotate v1.4.0 --message "Bembel 1.4.0"
git push origin v1.4.0
gh run watch    # select the run of release.yml
```

The workflow runs the slow tiers first: property tests at full size, advisories, and the kind cluster with `deploy/dev/smoke.sh`. A failure there stops the release before any push.

## 3. Check the result

| Output | Where |
|---|---|
| Image for linux/amd64 and linux/arm64, signed, with SBOM attestation | `ghcr.io/dennisklein/bembel:1.4.0`, also `1.4`, `1` and `latest` |
| Chart, signed | `oci://ghcr.io/dennisklein/charts/bembel`, version `1.4.0` |
| Static binary `bembel` (server, CLI and puller), with SBOM | Release asset `bembel-1.4.0-linux-<arch>.tar.gz` |
| Ansible collection `bembel.core` | Release asset `bembel-core-1.4.0.tar.gz` |
| Cinc cookbook `bembel` | Release asset `bembel-cookbook-1.4.0.tar.gz` |
| Checksums with a Sigstore bundle | Release assets `SHA256SUMS`, `SHA256SUMS.sigstore.json` |

A pre-release gets only the full version tag; it is never `latest`. A `0.x` release gets no major tag.

Verify the signatures:

```sh
id=https://github.com/dennisklein/bembel/.github/workflows/release.yml@refs/tags/v1.4.0
issuer=https://token.actions.githubusercontent.com
cosign verify ghcr.io/dennisklein/bembel:1.4.0 --certificate-identity "$id" --certificate-oidc-issuer "$issuer"
cosign verify ghcr.io/dennisklein/charts/bembel:1.4.0 --certificate-identity "$id" --certificate-oidc-issuer "$issuer"
cosign verify-blob SHA256SUMS --bundle SHA256SUMS.sigstore.json --certificate-identity "$id" --certificate-oidc-issuer "$issuer"
sha256sum --check --ignore-missing SHA256SUMS
```

## When the workflow fails

- Until the image gets its tags, nothing is public. Fix the cause on `main`, delete the tag with `git push --delete origin v1.4.0`, and tag again.
- After a push, never move the tag. Fix the cause and release the next patch version.

See [operations](/bembel/design/operations/#upgrade) for the upgrade steps of a running installation.
