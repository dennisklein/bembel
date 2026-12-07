#!/usr/bin/env bash
# Downloads the CRDs of the custom resources of the chart at pinned
# versions and writes kubeconform schemas to the directory $1.
set -euo pipefail

out="${1:?usage: fetch.sh <out-dir>}"
CNPG_VERSION=1.30.2
BARMAN_CLOUD_VERSION=0.16.0
PROMETHEUS_OPERATOR_VERSION=0.95.2

raw=https://raw.githubusercontent.com
crds="$(mktemp -d)"
trap 'rm -rf "$crds"' EXIT

curl -fsSL -o "$crds/cnpg.yaml" \
  "$raw/cloudnative-pg/cloudnative-pg/release-${CNPG_VERSION%.*}/releases/cnpg-$CNPG_VERSION.yaml"
curl -fsSL -o "$crds/objectstores.yaml" \
  "$raw/cloudnative-pg/plugin-barman-cloud/v$BARMAN_CLOUD_VERSION/config/crd/bases/barmancloud.cnpg.io_objectstores.yaml"
for kind in servicemonitors podmonitors prometheusrules; do
  curl -fsSL -o "$crds/$kind.yaml" \
    "$raw/prometheus-operator/prometheus-operator/v$PROMETHEUS_OPERATOR_VERSION/example/prometheus-operator-crd/monitoring.coreos.com_$kind.yaml"
done
python3 "$(dirname "$0")/crd2schema.py" "$out" "$crds"/*.yaml
