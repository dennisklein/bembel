#!/usr/bin/env bash
# Creates the kind cluster bembel-dev and installs Bembel in it.
# See the design page "Operations", section "Development setup".
set -euo pipefail
cd "$(dirname "$0")/../.."

for tool in kind kubectl helm docker; do
  command -v "$tool" >/dev/null || { echo "dev-up: $tool is required" >&2; exit 1; }
done
if [ ! -f deploy/helm/bembel/Chart.yaml ]; then
  echo "dev-up: the chart deploy/helm/bembel is missing" >&2
  exit 1
fi

if ! kind get clusters | grep -qx bembel-dev; then
  kind create cluster --config deploy/dev/kind.yaml
fi
docker build --tag bembel:dev .
kind load docker-image bembel:dev --name bembel-dev
helm upgrade --install bembel deploy/helm/bembel --values deploy/dev/values.yaml --wait
echo "dev-up: Bembel answers on http://localhost:8080"
