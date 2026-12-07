#!/usr/bin/env bash
# Creates the kind cluster bembel-dev and installs Bembel in it.
# See the design page "Operations", section "Development setup".
# The script can run again: each step skips what exists.
set -euo pipefail
cd "$(dirname "$0")/../.."

CLUSTER=bembel-dev
CNPG_VERSION=1.30.2
CNPG_MANIFEST="https://raw.githubusercontent.com/cloudnative-pg/cloudnative-pg/release-${CNPG_VERSION%.*}/releases/cnpg-${CNPG_VERSION}.yaml"
# The client secret of realm.json. Only for this cluster.
OIDC_CLIENT_SECRET=bembel-dev-client-secret

step() { printf '\n== dev-up: %s\n' "$*"; }

for tool in kind kubectl helm docker openssl; do
  command -v "$tool" >/dev/null || { echo "dev-up: $tool is required" >&2; exit 1; }
done
if [ ! -f deploy/helm/bembel/Chart.yaml ]; then
  echo "dev-up: the chart deploy/helm/bembel is missing" >&2
  exit 1
fi

step "1/6 kind cluster $CLUSTER"
if ! kind get clusters | grep -qx "$CLUSTER"; then
  kind create cluster --config deploy/dev/kind.yaml
fi
kubectl config use-context "kind-$CLUSTER" >/dev/null

step "2/6 CloudNativePG operator $CNPG_VERSION"
kubectl apply --server-side --force-conflicts -f "$CNPG_MANIFEST" >/dev/null
kubectl -n cnpg-system rollout status deployment/cnpg-controller-manager --timeout=5m

step "3/6 Keycloak with the realm dev"
kubectl create namespace keycloak --dry-run=client -o yaml | kubectl apply -f - >/dev/null
kubectl -n keycloak create configmap keycloak-realm --from-file=realm.json=deploy/dev/realm.json \
  --dry-run=client -o yaml | kubectl apply -f - >/dev/null
kubectl apply -f deploy/dev/keycloak.yaml >/dev/null
kubectl -n keycloak rollout status deployment/keycloak --timeout=10m

step "4/6 image bembel:dev"
docker build --tag bembel:dev .
kind load docker-image bembel:dev --name "$CLUSTER"

step "5/6 chart with deploy/dev/values.yaml"
secret() {
  local name="$1"
  shift
  if ! kubectl get secret "$name" >/dev/null 2>&1; then
    kubectl create secret generic "$name" "$@" >/dev/null
  fi
}
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
openssl genpkey -algorithm ed25519 -out "$tmp/ed25519.pem" 2>/dev/null
secret bembel-oidc --from-literal=client-secret="$OIDC_CLIENT_SECRET"
secret bembel-session --from-literal=key="$(openssl rand -base64 32)"
secret bembel-export-key --from-file=ed25519.pem="$tmp/ed25519.pem"
helm upgrade --install bembel deploy/helm/bembel \
  --values deploy/dev/values.yaml --wait --timeout 10m
# The pod restarts on a new image only when its spec changes.
kubectl rollout restart deployment/bembel >/dev/null
kubectl rollout status deployment/bembel --timeout=5m

step "6/6 first team"
if ! kubectl exec deployment/bembel -c bembel -- \
  bembel admin bootstrap --team infra --oidc-group bembel-admins; then
  echo "dev-up: bootstrap failed; it also fails when the team infra exists" >&2
fi

cat <<EOF

dev-up: Bembel answers on http://localhost:8080
dev-up: Keycloak answers on http://localhost:8180 (realm dev; persons
        admin1, editor1, viewer1 with password "dev"; admin1 is in bembel-admins)
EOF
