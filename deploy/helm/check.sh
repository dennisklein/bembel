#!/usr/bin/env bash
# The chart tier: helm lint --strict with each lint case, the helm-unittest
# suites, and helm template | kubeconform -strict with pinned schemas.
# Needs helm with the unittest plugin, kubeconform, curl and python3 with
# PyYAML. Set SCHEMAS to a directory to reuse downloaded schemas.
set -euo pipefail
cd "$(dirname "$0")"

KUBE_VERSION="${KUBE_VERSION:-1.37.0}"
chart=bembel
schemas="${SCHEMAS:-$(mktemp -d)}"

if [ -z "$(ls -A "$schemas" 2>/dev/null)" ]; then
  schemas/fetch.sh "$schemas" >/dev/null
fi

for values in "$chart"/ci/*-values.yaml; do
  echo "== $values"
  helm lint --strict "$chart" --kube-version "$KUBE_VERSION" --values "$values"
  helm template bembel "$chart" --kube-version "$KUBE_VERSION" --values "$values" \
    | kubeconform -strict -summary \
        -kubernetes-version "$KUBE_VERSION" \
        -schema-location default \
        -schema-location "$schemas/{{ .ResourceKind }}_{{ .ResourceAPIVersion }}.json"
done

helm unittest "$chart"
